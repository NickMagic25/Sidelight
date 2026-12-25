package main

import (
	"crypto/rand"
	"encoding/hex"
	"log"
	"strings"
	"time"
)

// Bind an explicit source update opt-in to the current installation. Forgetting
// the app and installing even the exact same IPA creates a new generation.
// Never silently transfer an old consent to a new app, signing team or device.
func (a *api) sourceUpdate(generation, currentID, nextID string) (string, string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.sourceUpdateLocked(generation, currentID, nextID)
}
func (a *api) sourceUpdateLocked(generation, currentID, nextID string) (string, string) {
	if a.active() && generation == "" {
		return "", "busy"
	}
	d := a.device()
	if !d.Ready && generation == "" {
		return "", "device_unavailable"
	}
	next := a.ledger.clone()
	for i := range next.Installations {
		item := &next.Installations[i]
		if item.AppID != currentID {
			if generation == "" {
				continue
			}
			followsActive := false
			if a.active() {
				running := a.Operations[0]
				followsActive = running.Automatic && running.Action == "update" && running.DeviceID == item.DeviceID && running.BundleID == item.BundleID && running.AppID == currentID
			}
			if !followsActive && (item.Pending == nil || item.Pending.AppID != currentID) {
				continue
			}
		}
		// A scheduled refresh that is waiting on a known-safe retry
		// still owns the app. Hold the upgrade until that refresh succeeds.
		waiting := generation != "" && item.Attention != "" && item.AutoRefresh && item.Next != nil
		if (item.DeviceID != d.ID && d.ID != "offline") || (item.Attention != "" && !waiting) {
			continue
		}
		signed := item.SignedID
		if len(signed) < 12 || signed[len(signed)-11] != '.' || !(strings.HasPrefix(signed, item.BundleID+".") || signed == item.BundleID) {
			return "", "app_conflict"
		}
		if generation == "" && nextID == "" {
			if item.Generation == "" {
				var key [16]byte
				rand.Read(key[:])
				item.Generation = hex.EncodeToString(key[:])
				if a.save(next) != nil {
					return "", "storage_unavailable"
				}
			}
			return item.Generation, ""
		}
		if generation == "" || item.Generation != generation || nextID == currentID {
			return "", "app_conflict"
		}
		app, err := a.catalog.Get(nextID)
		if err != nil || app.BundleID != item.BundleID {
			return "", "app_conflict"
		}
		// Only the worker can verify that the on-device copy is unchanged and
		// that its version is older. Mark it automatic to require both checks.
		if a.active() || !d.Ready || waiting {
			item.Pending = &pendingUpdate{AppID: nextID, After: time.Now().UTC()}
			if a.save(next) != nil {
				return "", "storage_unavailable"
			}
			return generation, "update_waiting"
		}
		item.Pending = nil
		next.enqueue("update", d.ID, nextID, item.BundleID, item.AutoRefresh, true, time.Now().UTC())
		if a.save(next) != nil {
			return "", "storage_unavailable"
		}
		return generation, ""
	}
	return "", "app_missing"
}

// Retain the exact verified release through contention and known-safe
// failures. Consult current consent before each retry, never a stale copy.
// Lock sources before the API, matching the ordering on initial opt-in.
func (a *api) retryDeferredUpdates(now time.Time) {
	s := a.sources
	s.mu.Lock()
	defer s.mu.Unlock()
	rows, err := s.load()
	if err != nil {
		return
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.active() {
		return
	}
	d := a.device()
	for idx, item := range a.Installations {
		p := item.Pending
		if p == nil {
			continue
		}
		authorized := false
		for _, r := range rows {
			if r.AutoUpdate && r.Generation != "" && r.Generation == item.Generation && r.AppID == p.AppID && r.BundleID == item.BundleID {
				if s.checking[r.ID] {
					return
				}
				authorized = true
				break
			}
		}
		if !authorized {
			next := a.ledger.clone()
			next.Installations[idx].Pending = nil
			if a.save(next) != nil {
				log.Print("cannot clear a cancelled update")
			}
			continue
		}
		if p.Skipped || !d.Ready || d.ID != item.DeviceID || now.Before(p.After) || item.Attention != "" {
			continue
		}
		if _, code := a.sourceUpdateLocked(item.Generation, item.AppID, p.AppID); code == "" {
			return
		}
	}
}
