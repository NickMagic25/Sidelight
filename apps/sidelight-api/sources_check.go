package main

import (
	"context"
	"log"
	"strings"
	"time"

	"sidelight-api/internal/catalog"
)

// Claim the source before leaving the lock for network I/O. A check only
// ever targets one subscription. The first import is always manual.
func (s *sourceStore) begin(id string, scheduled bool) (subscription, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.checking[id] {
		return subscription{}, sourceBusy
	}
	rows, err := s.load()
	if err != nil {
		return subscription{}, err
	}
	for _, row := range rows {
		if row.ID != id {
			continue
		}
		if scheduled && time.Since(row.CheckedAt) < checkInterval {
			return subscription{}, sourceBusy
		}
		s.checking[id] = true
		return row, nil
	}
	return subscription{}, sourceError("not_found")
}

func (a *api) latest(ctx context.Context, prior subscription) (sourceChoice, catalog.App, error) {
	kind, choices, err := a.sources.preview(ctx, prior.URL, prior.IncludePrereleases)
	if err != nil {
		return sourceChoice{}, catalog.App{}, err
	}
	var offer sourceChoice
	for _, c := range choices {
		if c.selector == prior.Selector && kind == prior.Kind {
			if offer.Key != "" {
				return sourceChoice{}, catalog.App{}, assetChanged
			}
			offer = c
		}
	}
	if offer.Key == "" {
		return sourceChoice{}, catalog.App{}, assetChanged
	}
	if offer.Key == prior.Key {
		// A user may have deliberately deleted an old library copy. Never
		// restore a previously imported release just because a timer fired.
		return offer, catalog.App{ID: prior.AppID}, nil
	}
	app, _, err := a.fetchRelease(ctx, offer, func(candidate catalog.App) error {
		if candidate.BundleID != prior.BundleID {
			return sourceError("bundle_mismatch")
		}
		if candidate.ID != prior.AppID && !higherVersion(candidate.Version, prior.Version) {
			return sourceError("version_conflict")
		}
		return nil
	})
	return offer, app, err
}

// A published digest ties the payload to the source, not to a verified
// developer. Only follow publishers the owner trusts. A GitHub tag alone
// is not an IPA version, so require an unambiguous match for device writes.
func (a *api) verifiedUpgrade(c sourceChoice, app catalog.App) string {
	if c.digest != app.ID {
		return "unverified_release"
	}
	if c.BundleID == "" && strings.TrimPrefix(strings.TrimPrefix(c.Version, "v"), "V") != app.Version {
		return "version_mismatch"
	}
	items, err := a.catalog.List()
	if err != nil {
		return "storage_error"
	}
	for _, item := range items {
		if item.BundleID == app.BundleID && item.ID != app.ID && !higherVersion(app.Version, item.Version) {
			return "version_conflict"
		}
	}
	return ""
}

func (a *api) runSourceCheck(ctx context.Context, id string, scheduled bool) (sourceInfo, error) {
	if !a.sourceSlot() {
		return sourceInfo{}, sourceBusy
	}
	defer func() { <-a.uploads }()
	s := a.sources
	prior, err := s.begin(id, scheduled)
	if err != nil {
		return sourceInfo{}, err
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Minute)
	defer cancel()
	offer, app, checkErr := a.latest(ctx, prior)
	s.mu.Lock()
	defer s.mu.Unlock()
	defer delete(s.checking, id)
	rows, err := s.load()
	if err != nil {
		return sourceInfo{}, err
	}
	for i := range rows {
		r := &rows[i]
		if r.ID != id {
			continue
		}
		if *r != prior {
			return sourceInfo{}, sourceBusy
		}
		r.CheckedAt = time.Now().UTC()
		switch {
		case checkErr != nil:
			code := sourceCode(checkErr)
			r.Code = string(code)
			if code != unreachableSource && code != sourceStorage {
				r.Generation, r.AutoUpdate = "", false
			}
		case app.ID == prior.AppID:
			r.Key = offer.Key
			r.Prerelease = offer.Prerelease
			r.Code = "current"
			if prior.AutoUpdate && prior.Key != offer.Key && offer.digest == "" {
				r.Generation, r.AutoUpdate, r.Code = "", false, "unverified_release"
			}
		default:
			r.Key, r.Name, r.Version, r.AppID = offer.Key, app.Name, app.Version, app.ID
			r.Prerelease = offer.Prerelease
			r.Code = "imported"
			if prior.AutoUpdate {
				// Save the new import with device consent OFF before queueing.
				// A crash or uncertain save must not result in a second attempt.
				r.Generation, r.AutoUpdate = "", false
				if code := a.verifiedUpgrade(offer, app); code != "" {
					r.Code = code
				} else {
					r.Code = "update_paused"
					if err = s.save(rows); err != nil {
						return sourceInfo{}, err
					}
					if ctx.Err() == nil {
						if gen, code := a.sourceUpdate(prior.Generation, prior.AppID, app.ID); code == "" || code == "update_waiting" {
							r.Generation, r.AutoUpdate, r.Code = gen, true, "update_queued"
							if code != "" {
								r.Code = code
							}
						}
					}
				}
			}
		}
		return r.sourceInfo, s.save(rows)
	}
	return sourceInfo{}, sourceError("not_found")
}

func (a *api) startSources(parent context.Context) func() {
	ctx, cancel := context.WithCancel(parent)
	done := make(chan struct{})
	go func() {
		defer close(done)
		ticker := time.NewTicker(time.Minute)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case now := <-ticker.C:
				a.retryDeferredUpdates(now)
				rows, err := a.sources.list()
				if err != nil {
					log.Print("source scheduler: cannot load subscriptions")
					continue
				}
				for _, r := range rows {
					if ctx.Err() != nil {
						return
					}
					if now.Sub(r.CheckedAt) < checkInterval {
						continue
					}
					if _, err = a.runSourceCheck(ctx, r.ID, true); err == sourceStorage {
						log.Print("source scheduler: cannot save check")
					}
				}
			}
		}
	}()
	return func() { cancel(); <-done }
}
