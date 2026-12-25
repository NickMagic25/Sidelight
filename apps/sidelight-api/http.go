package main

import (
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"log"
	"mime"
	"net/http"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode"
	"unicode/utf8"

	"sidelight-api/internal/catalog"
	"sidelight-api/internal/jobs"
)

//go:embed openapi.json
var spec []byte

const (
	maxIPA  int64 = 1 << 30
	pending       = "Enable the optional device worker to install and refresh from the server."
)

type api struct {
	sources *sourceStore
	*manager
	catalog        *catalog.Store
	limit          int64
	uploads        chan struct{}
	downloads      chan struct{}
	mu             sync.Mutex // serialize selection, recovery and removal
	relays         atomic.Int64
	pendingChanges atomic.Int64              // includes changes waiting for mu
	defaults       atomic.Pointer[selection] // immutable once published
	retryAfter     time.Time
}

func routes(store *catalog.Store, token string, limit int64) (http.Handler, error) {
	return routesWithManager(store, token, limit, &manager{})
}

func routesWithManager(store *catalog.Store, token string, limit int64, m *manager) (http.Handler, error) {
	a := &api{manager: m, catalog: store, limit: limit, uploads: make(chan struct{}, 2), downloads: make(chan struct{}, 4)}
	if err := a.loadDefaults(); err != nil {
		return nil, err
	}
	a.sources = newSourceStore(m.file)
	mux := http.NewServeMux()
	mux.HandleFunc("GET /api/v1/sources", a.sourcesHTTP)
	mux.HandleFunc("POST /api/v1/sources", a.sourcesHTTP)
	mux.HandleFunc("GET /api/v1/session", func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusNoContent)
	})
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, r *http.Request) {
		if a.snapshot(w) != nil {
			reply(w, http.StatusOK, map[string]string{"status": "ok"})
		}
	})
	mux.HandleFunc("GET /api/v1/openapi.json", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		w.Write(spec)
	})
	mux.HandleFunc("GET /api/v1/capabilities", func(w http.ResponseWriter, r *http.Request) {
		d := a.device()
		reply(w, http.StatusOK, map[string]any{
			"version": "v1", "uploadLimitBytes": limit,
			"install": d.Ready, "refresh": d.Ready, "update": d.Ready, "reason": d.Reason,
		})
	})
	mux.HandleFunc("GET /api/v1/devices", func(w http.ResponseWriter, r *http.Request) {
		devices := []any{}
		if a.spool != "" {
			devices = append(devices, a.device())
		}
		reply(w, http.StatusOK, map[string]any{"devices": devices})
	})
	mux.HandleFunc("POST /api/v1/accounts", a.accounts)
	mux.HandleFunc("POST /api/v1/setup", a.setup)
	mux.HandleFunc("POST /api/v1/enrollment", a.enrollment)
	mux.HandleFunc("POST /api/v1/operations", a.operation)
	mux.HandleFunc("GET /api/v1/operations", a.history)
	mux.HandleFunc("GET /api/v1/operations/{id}", a.history)
	mux.HandleFunc("PUT /api/v1/installations/{id}", a.manage)
	mux.HandleFunc("DELETE /api/v1/installations/{id}", a.manage)
	mux.HandleFunc("GET /api/v1/apps", a.list)
	mux.HandleFunc("POST /api/v1/apps", a.upload)
	mux.HandleFunc("GET /api/v1/apps/{id}", a.get)
	mux.HandleFunc("GET /api/v1/apps/{id}/ipa", a.download)
	mux.HandleFunc("DELETE /api/v1/apps/{id}", a.remove)
	mux.HandleFunc("PUT /api/v1/apps/{id}/default", a.selectDefault)
	mux.HandleFunc("DELETE /api/v1/apps/{id}/default", a.selectDefault)
	mux.HandleFunc("GET /api/v1/bundles/{bundleId}/ipa", a.download)
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		problem(w, 404, "not_found", "Unknown API route or method.")
	})
	m.api = a
	return authenticate(token, mux), nil
}

func reply(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(value)
}

func problem(w http.ResponseWriter, status int, code, message string) {
	reply(w, status, map[string]any{"error": map[string]string{"code": code, "message": message}})
}

func libraryError(w http.ResponseWriter, operation string, err error) {
	switch {
	case errors.Is(err, catalog.ErrNotFound):
		problem(w, 404, "not_found", "This version is no longer in the library.")
	case errors.Is(err, catalog.ErrDuplicate):
		problem(w, 409, "duplicate", "This IPA is already in the library.")
	case errors.Is(err, catalog.ErrInvalid):
		problem(w, 422, "invalid_ipa", catalog.InvalidMessage(err))
	case errors.Is(err, catalog.ErrTooLarge):
		problem(w, 413, "too_large", "The IPA exceeds the upload limit.")
	default:
		log.Printf("catalog %s: %v", operation, err)
		problem(w, 500, "storage_error", "The server could not access its library.")
	}
}

func (a *api) list(w http.ResponseWriter, r *http.Request) {
	// After an interrupted write, a normal snapshot could still show the
	// previous selection. Allow clients to avoid that stale confirmation.
	if r.URL.Query().Get("settled") == "1" && a.pendingChanges.Load() != 0 {
		w.Header().Set("Retry-After", "1")
		problem(w, 503, "busy", "A distribution change or deletion is still in progress.")
		return
	}
	defaults := a.snapshot(w)
	if defaults == nil {
		return
	}
	apps, err := a.catalog.List()
	items := make([]release, len(apps))
	for i, item := range apps {
		items[i] = defaults.describe(item)
	}
	if err != nil {
		libraryError(w, "list", err)
		return
	}
	reply(w, 200, map[string]any{"apps": items})
}

type uploadReader struct {
	io.Reader
	interrupted bool
}

func (b *uploadReader) Read(p []byte) (int, error) {
	n, err := b.Reader.Read(p)
	if err != nil && err != io.EOF {
		b.interrupted = true
	}
	return n, err
}

func (a *api) upload(w http.ResponseWriter, r *http.Request) {
	typ, _, err := mime.ParseMediaType(r.Header.Get("Content-Type"))
	if err != nil || typ != "application/octet-stream" {
		problem(w, 415, "unsupported_media_type", "Send the IPA as application/octet-stream.")
		return
	}
	if r.ContentLength > a.limit {
		libraryError(w, "upload", catalog.ErrTooLarge)
		return
	}
	select {
	case a.uploads <- struct{}{}:
		defer func() { <-a.uploads }()
	default:
		problem(w, 429, "busy", "Two uploads are in progress. Try again shortly.")
		return
	}
	body := &uploadReader{Reader: r.Body}
	app, err := a.catalog.Add(body, a.limit)
	if err != nil && body.interrupted {
		problem(w, 400, "interrupted_upload", "The upload was interrupted. Try sending the IPA again.")
		return
	}
	if err != nil {
		libraryError(w, "upload", err)
		return
	}
	w.Header().Set("Location", "/api/v1/apps/"+app.ID)
	reply(w, 201, release{App: app})
}

func (a *api) get(w http.ResponseWriter, r *http.Request) {
	defaults := a.snapshot(w)
	if defaults == nil {
		return
	}
	app, err := a.catalog.Get(r.PathValue("id"))
	item := defaults.describe(app)
	if err != nil {
		libraryError(w, "get", err)
		return
	}
	reply(w, 200, item)
}

func (a *api) download(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	if bundle := r.PathValue("bundleId"); bundle != "" {
		defaults := a.snapshot(w)
		if defaults == nil {
			return
		}
		id = defaults[bundle]
		if id == "" {
			problem(w, 404, "no_default", "This app has no default download.")
			return
		}
	}
	name := id + ".ipa"
	setHeaders := func() {
		w.Header().Set("Content-Disposition", mime.FormatMediaType("attachment", map[string]string{"filename": name}))
		w.Header().Set("Content-Type", "application/octet-stream")
		w.Header().Set("ETag", `"`+id+`"`)
	}
	if r.Method == http.MethodHead {
		app, err := a.catalog.Get(id)
		if err != nil {
			libraryError(w, "download", err)
			return
		}
		setHeaders()
		w.Header().Set("Accept-Ranges", "bytes")
		w.Header().Set("Content-Length", strconv.FormatInt(app.SizeBytes, 10))
		return
	}
	select {
	case a.downloads <- struct{}{}:
		defer func() { <-a.downloads }()
	default:
		problem(w, 429, "busy", "Four downloads are in progress. Try again shortly.")
		return
	}
	f, err := a.catalog.ArchiveContext(r.Context(), id)
	if err != nil {
		if r.Context().Err() == nil {
			libraryError(w, "download", err)
		}
		return
	}
	defer f.Close()
	setHeaders()
	http.ServeContent(w, r, name, time.Time{}, f)
}

func (a *api) remove(w http.ResponseWriter, r *http.Request) {
	defer a.beginChange()()
	app, err := a.catalog.Get(r.PathValue("id"))
	if err != nil {
		libraryError(w, "remove", err)
		return
	}
	defaults := a.defaultsLocked(w)
	if defaults == nil {
		return
	}
	if defaults[app.BundleID] == app.ID {
		problem(w, 409, "default_in_use", "Change or clear the default before removing this version.")
		return
	}
	if a.manager != nil && a.pinned(app.ID) {
		problem(w, 409, "installation_in_use", "Stop managing this version or finish its device operation before deleting it.")
		return
	}
	if err := a.catalog.Delete(app.ID); errors.Is(err, catalog.ErrCleanup) {
		// The delete was committed. Startup retries garbage collection.
		log.Printf("catalog delete: %v", err)
	} else if err != nil {
		libraryError(w, "remove", err)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (a *api) operation(w http.ResponseWriter, r *http.Request) {
	typ, _, err := mime.ParseMediaType(r.Header.Get("Content-Type"))
	if err != nil || typ != "application/json" {
		problem(w, 415, "unsupported_media_type", "Send a JSON operation request.")
		return
	}
	var op struct {
		Options *jobs.InstallOptions `json:"options,omitempty"`
		Action  string               `json:"action"`
		Device  string               `json:"deviceId"`
		App     string               `json:"appId"`
		Auto    *bool                `json:"autoRefresh"`
	}
	dec := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10))
	dec.DisallowUnknownFields()
	if dec.Decode(&op) != nil || dec.Decode(new(any)) != io.EOF ||
		(op.Action != "install" && op.Action != "refresh" && op.Action != "update") ||
		strings.TrimSpace(op.Device) == "" || !validID(op.App) {
		problem(w, 400, "invalid_operation", "Supply an action, deviceId and appId.")
		return
	}
	if o := op.Options; o != nil {
		if op.Action != "install" || strings.TrimSpace(o.Name) != o.Name || utf8.RuneCountInString(o.Name) > 60 || strings.IndexFunc(o.Name, unicode.IsControl) >= 0 {
			problem(w, 400, "invalid_option", "Choose options only on first install. Use a name of up to 60 characters without control characters or surrounding spaces.")
			return
		}
		slices.Sort(o.RemovedAddons)
		if !catalog.ValidAddons(o.RemovedAddons) || (o.StripAddons && len(o.RemovedAddons) != 0) {
			problem(w, 400, "invalid_option", "Choose individual add-ons to omit or remove all add-ons.")
			return
		}
		if o.Name == "" && len(o.RemovedAddons) == 0 && !o.StripAddons && !o.SingleProfile &&
			!o.FileSharing && !o.GameMode && !o.ProMotion && !o.IPadFullScreen {
			op.Options = nil
		}
	}
	a.submit(w, op.Action, op.Device, op.App, op.Auto, op.Options)
}

func validID(id string) bool {
	if len(id) != 64 || strings.ToLower(id) != id {
		return false
	}
	_, err := hex.DecodeString(id)
	return err == nil
}
