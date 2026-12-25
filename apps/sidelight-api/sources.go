package main

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"io"
	"mime"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"sidelight-api/internal/catalog"
	"sidelight-api/internal/jobs"
)

const (
	maxFollows    = 64
	checkInterval = 6 * time.Hour
)

type sourceError string

func (e sourceError) Error() string { return string(e) }

const (
	invalidSource     sourceError = "invalid_source"
	invalidLink       sourceError = "invalid_link"
	unreachableSource sourceError = "source_unavailable"
	sourceTooLarge    sourceError = "source_too_large"
	noSourceApps      sourceError = "no_apps"
	sourceStorage     sourceError = "storage_error"
	sourceBusy        sourceError = "busy"
	assetChanged      sourceError = "asset_changed"
)

var sourceErrors = map[sourceError]struct {
	status  int
	message string
}{
	invalidSource:      {400, "Check the source format and choices."},
	invalidLink:        {400, "Use public HTTPS on port 443, without a password, query or fragment."},
	unreachableSource:  {502, "Could not fetch this public source. Check the address or try later."},
	sourceTooLarge:     {413, "The source exceeds 20 MB or lists too many entries."},
	noSourceApps:       {422, "No suitable apps were found in this release or feed."},
	assetChanged:       {409, "This release changed or disappeared. Preview the link again."},
	"invalid_ipa":      {422, "This release is not a usable IPA."},
	"too_large":        {413, "The IPA exceeds the upload limit."},
	"bundle_mismatch":  {422, "The downloaded app has a different bundle ID."},
	"version_mismatch": {422, "The IPA version does not match the release."},
	"digest_mismatch":  {422, "The IPA does not match the published checksum."},
	"version_conflict": {409, "Review the versions in the library before updating."},
	"already_followed": {409, "Already following this app. Check or remove its source first."},
	"not_found":        {404, "This app is no longer followed."},
	"not_managed":      {409, "Install this exact version on the enrolled device and check its status first."},
	"limit":            {409, "Stop following an app before adding another."},
	sourceBusy:         {429, "A transfer or source check is in progress. Try again shortly."},
	sourceStorage:      {500, "Could not read or save the source settings. Check the library before trying again."},
}

func sourceCode(err error) sourceError {
	var code sourceError
	switch {
	case errors.As(err, &code):
		return code
	case errors.Is(err, catalog.ErrInvalid):
		return "invalid_ipa"
	case errors.Is(err, catalog.ErrTooLarge):
		return "too_large"
	default:
		return sourceStorage
	}
}

func sourceProblem(w http.ResponseWriter, err error) {
	code := sourceCode(err)
	info, ok := sourceErrors[code]
	if !ok {
		code, info = sourceStorage, sourceErrors[sourceStorage]
	}
	problem(w, info.status, string(code), info.message)
}

type sourceInfo struct {
	ID                 string    `json:"id"`
	URL                string    `json:"url"`
	Kind               string    `json:"kind"`
	Key                string    `json:"key"`
	Name               string    `json:"name"`
	BundleID           string    `json:"bundleId"`
	Version            string    `json:"version"`
	AppID              string    `json:"appId"`
	CheckedAt          time.Time `json:"checkedAt"`
	Code               string    `json:"code"`
	AutoUpdate         bool      `json:"autoUpdate"`
	IncludePrereleases bool      `json:"includePrereleases"`
	Prerelease         bool      `json:"prerelease"`
}

type subscription struct {
	sourceInfo
	Selector   string `json:"selector"`
	Generation string `json:"generation,omitempty"`
}

type sourceStore struct {
	file   string
	client *http.Client
	// Never hold mu while fetching a feed or archive. Changes to a source
	// under review are refused until its check returns a durable result.
	mu       sync.Mutex
	checking map[string]bool
}

func newSourceStore(ledger string) *sourceStore {
	s := &sourceStore{client: newSourceClient(), checking: map[string]bool{}}
	if ledger != "" {
		s.file = filepath.Join(filepath.Dir(ledger), "sources.json")
	}
	return s
}

// Called under mu. Reread durable state instead of keeping an old snapshot
// when the outcome of a previous write is unknown.
func (s *sourceStore) load() ([]subscription, error) {
	var rows []subscription
	err := jobs.Read(s.file, &rows)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil || rows == nil || len(rows) > maxFollows {
		return nil, sourceStorage
	}
	ids, bundles := map[string]bool{}, map[string]bool{}
	for _, r := range rows {
		if !validID(r.ID) || !validID(r.Key) || !validID(r.AppID) || r.Selector == "" || r.Version == "" ||
			sourceLink(r.URL, true) == nil || !sourceBundle.MatchString(r.BundleID) ||
			(r.Kind != "github" && r.Kind != "feed") || r.AutoUpdate != (r.Generation != "") ||
			r.IncludePrereleases && r.Kind != "github" || r.Prerelease && !r.IncludePrereleases ||
			ids[r.ID] || bundles[r.BundleID] {
			return nil, sourceStorage
		}
		ids[r.ID], bundles[r.BundleID] = true, true
	}
	return rows, nil
}

func (s *sourceStore) save(rows []subscription) error {
	if s.file == "" || jobs.Write(s.file, rows) != nil {
		return sourceStorage
	}
	return nil
}

func (s *sourceStore) list() ([]sourceInfo, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	rows, err := s.load()
	out := make([]sourceInfo, len(rows))
	for i, r := range rows {
		out[i] = r.sourceInfo
	}
	return out, err
}

type sourceRequest struct {
	Action             string `json:"action"`
	URL                string `json:"url"`
	Key                string `json:"key"`
	ID                 string `json:"id"`
	Follow             *bool  `json:"follow"`
	AutoUpdate         *bool  `json:"autoUpdate"`
	IncludePrereleases *bool  `json:"includePrereleases"`
}

func (r sourceRequest) valid() bool {
	switch r.Action {
	case "preview":
		return r.ID == "" && r.URL != "" && r.Key == "" && r.Follow == nil && r.AutoUpdate == nil
	case "import":
		return r.ID == "" && r.URL != "" && validID(r.Key) &&
			(r.AutoUpdate == nil || !*r.AutoUpdate || r.Follow != nil && *r.Follow)
	case "remove", "check", "autoUpdate":
		return validID(r.ID) && r.URL == "" && r.Key == "" && r.Follow == nil && r.IncludePrereleases == nil &&
			(r.AutoUpdate != nil) == (r.Action == "autoUpdate")
	}
	return false
}

func (a *api) sourcesHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method == http.MethodGet || r.Method == http.MethodHead {
		rows, err := a.sources.list()
		if err != nil {
			sourceProblem(w, err)
			return
		}
		reply(w, 200, map[string]any{"sources": rows})
		return
	}
	typ, _, _ := mime.ParseMediaType(r.Header.Get("Content-Type"))
	if typ != "application/json" {
		problem(w, 415, "unsupported_media_type", "Send a JSON source request.")
		return
	}
	dec := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8<<10))
	dec.DisallowUnknownFields()
	var req sourceRequest
	if dec.Decode(&req) != nil || dec.Decode(new(any)) != io.EOF || !req.valid() {
		sourceProblem(w, invalidSource)
		return
	}
	req.URL = strings.TrimSpace(req.URL)
	ctx, cancel := context.WithTimeout(r.Context(), 15*time.Minute)
	defer cancel()
	switch req.Action {
	case "preview", "import":
		if !a.sourceSlot() {
			sourceProblem(w, sourceBusy)
			return
		}
		defer func() { <-a.uploads }()
		kind, choices, err := a.sources.preview(ctx, req.URL, req.IncludePrereleases != nil && *req.IncludePrereleases)
		if err != nil {
			sourceProblem(w, err)
			return
		}
		if req.Action == "preview" {
			reply(w, 200, map[string]any{"kind": kind, "choices": choices})
			return
		}
		i := slices.IndexFunc(choices, func(c sourceChoice) bool { return c.Key == req.Key })
		if i < 0 {
			sourceProblem(w, assetChanged)
			return
		}
		follow := req.Follow != nil && *req.Follow
		if follow && kind == "ipa" {
			sourceProblem(w, invalidSource)
			return
		}
		app, duplicate, err := a.fetchRelease(ctx, choices[i], func(app catalog.App) error {
			if !follow {
				return nil
			}
			// A rejected subscription should not publish a different app by
			// surprise. Check again after committing to handle concurrent imports.
			if req.AutoUpdate != nil && *req.AutoUpdate {
				if _, err := a.catalog.Get(app.ID); err != nil {
					return sourceError("not_managed")
				}
			}
			s := a.sources
			s.mu.Lock()
			defer s.mu.Unlock()
			_, err := s.canFollow(app.BundleID)
			return err
		})
		if err != nil {
			sourceProblem(w, err)
			return
		}
		result := map[string]any{"duplicate": duplicate}
		if follow {
			row, err := a.follow(req, kind, choices[i], app)
			if err != nil {
				sourceProblem(w, err)
				return
			}
			result["source"] = row
		}
		defaults := a.snapshot(w)
		if defaults == nil {
			return
		}
		result["app"] = defaults.describe(app)
		reply(w, 200, result)
	case "check":
		row, err := a.runSourceCheck(ctx, req.ID, false)
		if err != nil {
			sourceProblem(w, err)
			return
		}
		reply(w, 200, map[string]any{"source": row})
	case "remove", "autoUpdate":
		row, err := a.changeSource(req)
		if err != nil {
			sourceProblem(w, err)
			return
		}
		if req.Action == "remove" {
			w.WriteHeader(204)
			return
		}
		reply(w, 200, map[string]any{"source": row})
	}
}

// Share the upload budget with client-supplied archives.
func (a *api) sourceSlot() bool {
	select {
	case a.uploads <- struct{}{}:
		return true
	default:
		return false
	}
}

func (a *api) fetchRelease(ctx context.Context, c sourceChoice, check func(catalog.App) error) (catalog.App, bool, error) {
	if c.digest != "" && !validID(c.digest) {
		return catalog.App{}, false, sourceError("digest_mismatch")
	}
	res, err := a.sources.fetch(ctx, c.link)
	if err != nil {
		return catalog.App{}, false, err
	}
	defer res.Body.Close()
	if res.ContentLength > a.limit {
		return catalog.App{}, false, catalog.ErrTooLarge
	}
	body := &uploadReader{Reader: res.Body}
	var id string
	app, err := a.catalog.AddChecked(body, a.limit, func(app catalog.App) error {
		id = app.ID
		if c.digest != "" && c.digest != id {
			return sourceError("digest_mismatch")
		}
		if c.BundleID != "" && app.BundleID != c.BundleID {
			return sourceError("bundle_mismatch")
		}
		if c.BundleID != "" && c.Version != app.Version {
			return sourceError("version_mismatch")
		}
		return check(app)
	})
	if body.interrupted {
		return catalog.App{}, false, unreachableSource
	}
	if errors.Is(err, catalog.ErrDuplicate) {
		app, err = a.catalog.Get(id)
		return app, true, err
	}
	return app, false, err
}

func (s *sourceStore) canFollow(bundle string) ([]subscription, error) {
	rows, err := s.load()
	if err != nil {
		return nil, err
	}
	if slices.ContainsFunc(rows, func(r subscription) bool { return r.BundleID == bundle }) {
		return nil, sourceError("already_followed")
	}
	if len(rows) >= maxFollows {
		return nil, sourceError("limit")
	}
	return rows, nil
}

func (a *api) follow(req sourceRequest, kind string, c sourceChoice, app catalog.App) (sourceInfo, error) {
	s := a.sources
	s.mu.Lock()
	defer s.mu.Unlock()
	rows, err := s.canFollow(app.BundleID)
	if err != nil {
		return sourceInfo{}, err
	}
	row := subscription{
		sourceInfo: sourceInfo{
			ID: sourceHash(rand.Text()), URL: req.URL, Kind: kind, Key: c.Key,
			Name: app.Name, BundleID: app.BundleID, Version: app.Version, AppID: app.ID,
			Code: "imported", CheckedAt: time.Now().UTC(),
			IncludePrereleases: req.IncludePrereleases != nil && *req.IncludePrereleases,
			Prerelease:         c.Prerelease,
		},
		Selector: c.selector,
	}
	if req.AutoUpdate != nil && *req.AutoUpdate {
		if err = a.bindSource(&row, true); err != nil {
			return sourceInfo{}, err
		}
	}
	return row.sourceInfo, s.save(append(rows, row))
}

func (a *api) bindSource(row *subscription, enabled bool) error {
	if !enabled {
		row.Generation = ""
		row.AutoUpdate = false
		return nil
	}
	generation, code := a.sourceUpdate("", row.AppID, "")
	switch code {
	case "":
		row.Generation, row.AutoUpdate = generation, true
		row.Code = "current"
		return nil
	case "busy":
		return sourceBusy
	case "storage_unavailable":
		return sourceStorage
	default:
		return sourceError("not_managed")
	}
}

func (a *api) changeSource(req sourceRequest) (sourceInfo, error) {
	s := a.sources
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.checking[req.ID] {
		return sourceInfo{}, sourceBusy
	}
	rows, err := s.load()
	if err != nil {
		return sourceInfo{}, err
	}
	for i := range rows {
		if rows[i].ID != req.ID {
			continue
		}
		if req.Action == "remove" {
			return sourceInfo{}, s.save(slices.Delete(rows, i, i+1))
		}
		if err = a.bindSource(&rows[i], *req.AutoUpdate); err != nil {
			return sourceInfo{}, err
		}
		return rows[i].sourceInfo, s.save(rows)
	}
	return sourceInfo{}, sourceError("not_found")
}
