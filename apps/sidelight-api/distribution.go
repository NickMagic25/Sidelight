package main

import (
	"errors"
	"log"
	"maps"
	"net/http"
	"time"

	"sidelight-api/internal/catalog"
)

// Choosing a download is explicit. Import, sort order and app-supplied
// version labels can never silently promote an archive to other clients.
type release struct {
	catalog.App
	IsDefault bool `json:"isDefault"`
}

type selection map[string]string

// During a slow bucket write, readers still see the last committed choice.
// Only a failed write with an unknown outcome invalidates that snapshot.
func (a *api) snapshot(w http.ResponseWriter) selection {
	if current := a.defaults.Load(); current != nil {
		return *current
	}
	if !a.mu.TryLock() {
		defaultsUnavailable(w)
		return nil
	}
	defer a.mu.Unlock()
	return a.defaultsLocked(w)
}

func (a *api) defaultsLocked(w http.ResponseWriter) selection {
	if current := a.defaults.Load(); current != nil {
		return *current
	}
	if !time.Now().Before(a.retryAfter) {
		if err := a.loadDefaults(); err == nil {
			return *a.defaults.Load()
		} else {
			log.Printf("catalog reload defaults: %v", err)
		}
		a.retryAfter = time.Now().Add(time.Second)
	}
	defaultsUnavailable(w)
	return nil
}

// Caller holds a.mu or is still starting up.
func (a *api) loadDefaults() error {
	values, err := a.catalog.LoadDefaults()
	if err != nil {
		return err
	}
	if values == nil {
		values = make(map[string]string)
	}
	for bundle, id := range values {
		app, err := a.catalog.Get(id)
		if err != nil || app.BundleID != bundle {
			return errors.New("a default does not match any stored version for its bundle")
		}
	}
	current := selection(values)
	a.defaults.Store(&current)
	return nil
}

func (defaults selection) describe(app catalog.App) release {
	return release{App: app, IsDefault: defaults[app.BundleID] == app.ID}
}

// Account for queued changes too. A reconciliation request can otherwise
// slip between two writers and present the first result as the final one.
func (a *api) beginChange() func() {
	a.pendingChanges.Add(1)
	a.mu.Lock()
	return func() {
		a.mu.Unlock()
		a.pendingChanges.Add(-1)
	}
}

func (a *api) selectDefault(w http.ResponseWriter, r *http.Request) {
	defer a.beginChange()()
	defaults := a.defaultsLocked(w)
	if defaults == nil {
		return
	}
	app, err := a.catalog.Get(r.PathValue("id"))
	if err != nil {
		libraryError(w, "select default", err)
		return
	}
	next := maps.Clone(defaults)
	if r.Method == http.MethodDelete {
		// A stale client must never clear a newer choice.
		if next[app.BundleID] != app.ID {
			problem(w, 409, "not_default", "This version is not the current default.")
			return
		}
		delete(next, app.BundleID)
	} else {
		next[app.BundleID] = app.ID
	}
	if err := a.catalog.SaveDefaults(next); err != nil {
		// A remote write could have succeeded even if the response was
		// lost. Block removal rather than risk deleting the chosen build.
		a.defaults.Store(nil)
		if reloadErr := a.loadDefaults(); reloadErr != nil {
			a.retryAfter = time.Now().Add(time.Second)
			log.Printf("catalog reload defaults: %v", reloadErr)
		}
		libraryError(w, "save defaults", err)
		return
	}
	a.defaults.Store(&next)
	w.WriteHeader(http.StatusNoContent)
}

func defaultsUnavailable(w http.ResponseWriter) {
	w.Header().Set("Retry-After", "1")
	problem(w, 503, "storage_error", "Could not load distribution settings. Try again shortly.")
}
