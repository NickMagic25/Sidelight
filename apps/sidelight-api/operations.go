package main

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"mime"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"syscall"
	"time"

	"sidelight-api/internal/jobs"
)

type operation struct {
	Options     *jobs.InstallOptions `json:"options,omitempty"`
	SigningTeam string               `json:"signingTeam,omitempty"`
	ID          string               `json:"id"`
	Action      string               `json:"action"`
	DeviceID    string               `json:"deviceId"`
	AppID       string               `json:"appId"`
	BundleID    string               `json:"bundleId"`
	Status      string               `json:"status"`
	Code        string               `json:"code,omitempty"`
	CreatedAt   time.Time            `json:"createdAt"`
	Automatic   bool                 `json:"automatic"`
	AutoRefresh bool                 `json:"autoRefresh"`
}
type pendingUpdate struct {
	AppID   string    `json:"appId"`
	After   time.Time `json:"after"`
	Skipped bool      `json:"skipped,omitempty"`
}
type installation struct {
	Pending     *pendingUpdate       `json:"pendingUpdate,omitempty"`
	Options     *jobs.InstallOptions `json:"options,omitempty"`
	Generation  string               `json:"generation,omitempty"`
	AppID       string               `json:"appId"`
	BundleID    string               `json:"bundleId"`
	SignedID    string               `json:"installedBundleId"`
	DeviceID    string               `json:"deviceId"`
	ExpiresAt   time.Time            `json:"expiresAt"`
	AutoRefresh bool                 `json:"autoRefresh"`
	Next        *time.Time           `json:"nextRefreshAt,omitempty"`
	Attention   string               `json:"attention,omitempty"`
}
type ledger struct {
	Operations    []operation    `json:"operations"`
	Installations []installation `json:"installations"`
}

func (l ledger) active() bool {
	return len(l.Operations) > 0 && (l.Operations[0].Status == "queued" || l.Operations[0].Status == "running")
}
func (l ledger) pinned(id string) bool {
	return l.active() && l.Operations[0].AppID == id || slices.ContainsFunc(l.Installations, func(i installation) bool { return i.AppID == id })
}
func (l ledger) index(bundle string) int {
	return slices.IndexFunc(l.Installations, func(i installation) bool { return i.BundleID == bundle })
}
func (l ledger) clone() ledger {
	return ledger{Operations: append([]operation{}, l.Operations...), Installations: append([]installation{}, l.Installations...)}
}

// One API writer owns the ledger, in the same critical section as deletes.
// An archive stays pinned even if the service starts without its worker.
type manager struct {
	ledger
	file, spool string
	lock        *os.File
	api         *api
}

func openManager(root, spool string) (*manager, error) {
	m := &manager{file: filepath.Join(root, "operations.json"), spool: spool}
	// 512 installations + 100 operations, each with up to 8 KiB of
	// add-on names that may expand sixfold when JSON-escaped.
	if err := jobs.ReadBounded(m.file, &m.ledger, 32<<20); err != nil && !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	if spool != "" {
		info, err := os.Lstat(spool)
		if err != nil || !info.IsDir() || info.Mode().Perm()&0077 != 0 || !filepath.IsAbs(spool) || filepath.Clean(spool) == filepath.Clean(root) {
			return nil, errors.New("jobs must have a separate private directory")
		}
		lock, err := os.OpenFile(filepath.Join(spool, "api.lock"), os.O_CREATE|os.O_RDWR, 0600)
		if err != nil {
			return nil, err
		}
		if syscall.Flock(int(lock.Fd()), syscall.LOCK_EX|syscall.LOCK_NB) != nil {
			lock.Close()
			return nil, errors.New("another API is using the job volume")
		}
		m.lock = lock
	}
	return m, nil
}
func (m *manager) close() {
	if m.lock != nil {
		m.lock.Close()
	}
}
func (m *manager) save(next ledger) error {
	if err := jobs.Write(m.file, next); err != nil {
		return err
	}
	m.ledger = next
	return nil
}

func (m *manager) device() jobs.Device {
	if m.spool == "" {
		return jobs.Device{Reason: pending}
	}
	var p jobs.Pulse
	if jobs.Read(filepath.Join(m.spool, jobs.Heartbeat), &p) != nil || p.ID == "" || time.Since(p.CheckedAt) > 20*time.Second || time.Until(p.CheckedAt) > 5*time.Second {
		return jobs.Device{ID: "offline", Name: "iOS device", Reason: "Waiting for the server’s device worker."}
	}
	return p.Device
}

func (a *api) history(w http.ResponseWriter, r *http.Request) {
	a.mu.Lock()
	state := a.ledger.clone()
	a.mu.Unlock()
	if id := r.PathValue("id"); id != "" {
		for _, op := range state.Operations {
			if op.ID == id {
				reply(w, 200, op)
				return
			}
		}
		problem(w, 404, "not_found", "No such recent operation.")
		return
	}
	reply(w, 200, state)
}

func (l *ledger) enqueue(action, device, app, bundle string, auto, scheduled bool, now time.Time) operation {
	var id [16]byte
	rand.Read(id[:])
	op := operation{ID: hex.EncodeToString(id[:]), Action: action, DeviceID: device, AppID: app, BundleID: bundle, Status: "queued", CreatedAt: now, Automatic: scheduled, AutoRefresh: auto}
	if idx := l.index(bundle); idx >= 0 {
		op.Options = l.Installations[idx].Options
	}
	l.Operations = append([]operation{op}, l.Operations[:min(99, len(l.Operations))]...)
	return op
}

func (a *api) submit(w http.ResponseWriter, action, device, id string, auto *bool, options *jobs.InstallOptions) {
	if a.spool == "" {
		problem(w, 501, "device_unavailable", pending)
		return
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.active() {
		problem(w, 409, "busy", "Another device operation is active.")
		return
	}
	d := a.device()
	if !d.Ready || device != d.ID {
		problem(w, 409, "device_unavailable", "Check the enrolled device and the worker’s setup.")
		return
	}
	app, err := a.catalog.Get(id)
	if err != nil {
		libraryError(w, "queue", err)
		return
	}
	next := a.ledger.clone()
	idx := next.index(app.BundleID)
	automatic := true
	if idx < 0 {
		if action != "install" {
			problem(w, 409, "app_missing", "Install this app on the server first.")
			return
		}
		if options != nil {
			for _, name := range options.RemovedAddons {
				if !slices.Contains(app.Addons, name) {
					problem(w, 400, "invalid_option", "Choose add-ons from this version of the app.")
					return
				}
			}
		}
		if len(next.Installations) >= 512 {
			problem(w, 409, "limit", "Stop managing an app before adding another.")
			return
		}
	} else {
		prev := next.Installations[idx]
		if prev.DeviceID != device || action == "install" || (action == "refresh") != (prev.AppID == id) {
			problem(w, 409, "app_conflict", "Check the device and installed version. Refresh the same version or choose Update for a different one.")
			return
		}
		automatic = prev.AutoRefresh
	}
	if auto != nil {
		automatic = *auto
	}
	next.enqueue(action, device, id, app.BundleID, automatic, false, time.Now().UTC())
	op := &next.Operations[0]
	if action == "install" {
		op.Options = options
		op.SigningTeam = d.SigningTeam
	}
	if err := a.save(next); err != nil {
		libraryError(w, "queue operation", err)
		return
	}
	w.Header().Set("Location", "/api/v1/operations/"+op.ID)
	reply(w, 202, op)
}

func (a *api) manage(w http.ResponseWriter, r *http.Request) {
	var option struct {
		Auto *bool `json:"autoRefresh"`
	}
	if r.Method == http.MethodPut {
		typ, _, _ := mime.ParseMediaType(r.Header.Get("Content-Type"))
		if typ != "application/json" {
			problem(w, 415, "unsupported_media_type", "Send a JSON setting.")
			return
		}
		dec := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096))
		dec.DisallowUnknownFields()
		if dec.Decode(&option) != nil || option.Auto == nil || dec.Decode(new(any)) != io.EOF {
			problem(w, 400, "invalid_option", "Supply autoRefresh as true or false.")
			return
		}
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	next := a.ledger.clone()
	idx := slices.IndexFunc(next.Installations, func(i installation) bool { return i.AppID == r.PathValue("id") })
	if idx < 0 {
		problem(w, 404, "not_found", "This installation is no longer managed.")
		return
	}
	item := &next.Installations[idx]
	if next.active() && next.Operations[0].BundleID == item.BundleID {
		problem(w, 409, "busy", "Wait for this app’s device operation to finish.")
		return
	}
	if option.Auto == nil {
		next.Installations = slices.Delete(next.Installations, idx, idx+1)
	} else {
		if *option.Auto && !item.AutoRefresh && (item.Attention != "" || item.DeviceID != a.device().ID) {
			problem(w, 409, "needs_attention", "Check this installation and run a manual refresh before enabling automatic refresh.")
			return
		}
		if *option.Auto != item.AutoRefresh {
			item.AutoRefresh = *option.Auto
			item.schedule(time.Now().UTC())
		}
	}
	if err := a.save(next); err != nil {
		libraryError(w, "save installation", err)
		return
	}
	if option.Auto == nil {
		w.WriteHeader(204)
		return
	}
	reply(w, 200, item)
}

// Seven-day profiles renew two days before expiry. A short-lived profile
// renews after two thirds of its remaining life, with a floor to avoid loops.
func (i *installation) schedule(now time.Time) {
	i.Next = nil
	if !i.AutoRefresh || i.Attention != "" {
		return
	}
	due := i.ExpiresAt.Add(-min(48*time.Hour, i.ExpiresAt.Sub(now)/3))
	if due.Before(now.Add(5 * time.Minute)) {
		due = now.Add(5 * time.Minute)
	}
	i.Next = &due
}

func (l *ledger) finish(result jobs.Result, now time.Time) {
	op := &l.Operations[0]
	idx := l.index(op.BundleID)
	r := result.Checked(op.Action, now)
	if r.Status == "succeeded" && idx >= 0 {
		prior := l.Installations[idx]
		if prior.DeviceID != op.DeviceID || prior.SignedID != r.InstalledBundleID {
			r = jobs.Result{Status: "uncertain", Code: "receipt_invalid"}
		} else if op.Action == "refresh" && !r.ExpiresAt.After(prior.ExpiresAt) {
			r = jobs.Result{Status: "needs_attention", Code: "expiry_unchanged"}
		}
	}
	op.Status, op.Code = r.Status, r.Code
	if r.Status == "succeeded" {
		item := installation{Options: op.Options, Generation: op.ID, AppID: op.AppID, BundleID: op.BundleID, SignedID: r.InstalledBundleID, DeviceID: op.DeviceID, ExpiresAt: r.ExpiresAt, AutoRefresh: op.AutoRefresh}
		if idx >= 0 {
			item.Generation = l.Installations[idx].Generation
			// An automatic upgrade can have a newer verified release waiting
			// behind it. A successful manual install supersedes earlier intent.
			if op.Action == "refresh" || op.Automatic {
				item.Pending = l.Installations[idx].Pending
			}
		}
		item.schedule(now)
		if idx < 0 {
			l.Installations = append(l.Installations, item)
		} else {
			l.Installations[idx] = item
		}
		return
	}
	if r.Status == "retry" {
		op.Status = "needs_attention"
	}
	if idx < 0 {
		return
	}
	prev := &l.Installations[idx]
	if op.Action == "update" {
		switch {
		case r.Status == "retry" || r.Code == "worker_unavailable":
			if prev.Pending != nil {
				wait := *prev.Pending
				wait.After = now.Add(30 * time.Minute)
				prev.Pending = &wait
			} else if op.Automatic {
				prev.Pending = &pendingUpdate{AppID: op.AppID, After: now.Add(30 * time.Minute)}
			}
		case r.Status == "needs_attention" &&
			(r.Code == "addons_unconfirmed" || r.Code == "ipa_invalid" || r.Code == "ipa_mismatch"):
			// The device was not changed. Remember which verified release the
			// source advanced to without retrying this file. A newer waiting
			// release keeps its place and still needs current authorization.
			// A manual retry cannot create or cancel a source subscription.
			if op.Automatic && (prev.Pending == nil || prev.Pending.AppID == op.AppID) {
				prev.Pending = &pendingUpdate{AppID: op.AppID, After: now, Skipped: true}
			}
		default:
			prev.Pending = nil
		}
	}
	if r.Status == "uncertain" {
		prev.Pending = nil
	}
	// Never follow an ambiguous device write with a scheduled write.
	if r.Status == "uncertain" || op.Action == "refresh" {
		prev.Attention, prev.Next = r.Code, nil
		if !prev.AutoRefresh {
			return
		}
		// Retry only known safe outcomes. A sleeping device can remain
		// unreachable past expiry and still needs renewal when it returns.
		remaining := prev.ExpiresAt.Sub(now)
		delay := min(time.Hour, max(5*time.Minute, remaining/4))
		if remaining <= 0 {
			delay = 6 * time.Hour
		}
		switch {
		case r.Status == "retry", r.Code == "worker_unavailable", r.Code == "target_changed":
		case r.Code == "expiry_unchanged":
			// Apple may give a still-current profile back. Preserve the
			// original scheduled renewal if this was an early manual attempt.
			delay = max(delay, remaining-48*time.Hour)
		default:
			return
		}
		retry := now.Add(delay)
		prev.Next = &retry
	}
}

// At most one operation is active, including across an API restart. The
// queued phase has no worker-visible files. Running is durable *before*
// publication, so a crash cannot cause the API to dispatch a second copy.
func (m *manager) start(parent context.Context) func() {
	if m.spool == "" {
		return func() {}
	}
	ctx, cancel := context.WithCancel(parent)
	done := make(chan struct{})
	go func() {
		defer close(done)
		ticker := time.NewTicker(time.Second)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				if err := m.step(ctx, time.Now().UTC()); err != nil {
					log.Printf("operation scheduler: %v", err)
				}
			}
		}
	}()
	return func() { cancel(); <-done }
}

func (m *manager) step(ctx context.Context, now time.Time) error {
	a := m.api
	a.mu.Lock()
	defer a.mu.Unlock()
	running := filepath.Join(m.spool, jobs.Running)
	var receipt jobs.Receipt
	err := jobs.Read(filepath.Join(running, "receipt.json"), &receipt)
	if err == nil {
		if m.active() && m.Operations[0].ID == receipt.ID && m.Operations[0].Status == "running" {
			next := m.ledger.clone()
			next.finish(receipt.Result, now)
			if err = m.save(next); err != nil {
				return err
			}
		}
		if !slices.ContainsFunc(m.Operations, func(op operation) bool { return op.ID == receipt.ID && op.Status != "queued" && op.Status != "running" }) {
			return errors.New("unrecognized receipt, check the jobs and data volumes")
		}
		// Remove the whole directory from view before removing individual files.
		retired := filepath.Join(m.spool, "retired")
		// A crash during cleanup must not obstruct the next completion.
		if err = os.RemoveAll(retired); err != nil {
			return err
		}
		if err = os.Rename(running, retired); err != nil {
			return err
		}
		return os.RemoveAll(retired)
	}
	if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	if !m.active() {
		d := m.device()
		if !d.Ready {
			return nil
		}
		for _, i := range m.Installations {
			if i.AutoRefresh && i.DeviceID == d.ID && i.Next != nil && !now.Before(*i.Next) {
				next := m.ledger.clone()
				next.enqueue("refresh", d.ID, i.AppID, i.BundleID, true, true, now)
				if err = m.save(next); err != nil {
					return err
				}
				break
			}
		}
		if !m.active() {
			return nil
		}
	}
	op := m.Operations[0]
	// Order matters: the worker atomically renames ready to running.
	for _, name := range []string{jobs.Ready, jobs.Running} {
		var req jobs.Request
		err = jobs.Read(filepath.Join(m.spool, name, "request.json"), &req)
		if err == nil {
			if req.ID != op.ID || op.Status != "running" {
				return errors.New("unrecognized job on worker volume")
			}
			return nil
		}
		if !errors.Is(err, os.ErrNotExist) {
			return err
		}
	}
	finish := func(result jobs.Result) error {
		next := m.ledger.clone()
		next.finish(result, now)
		return m.save(next)
	}
	if op.Status == "running" {
		return finish(jobs.Result{Status: "uncertain", Code: "worker_interrupted"})
	}
	d := m.device()
	if !d.Ready || now.Sub(op.CreatedAt) > 5*time.Minute {
		return finish(jobs.Result{Status: "needs_attention", Code: "worker_unavailable"})
	}
	if d.ID != op.DeviceID {
		return finish(jobs.Result{Status: "needs_attention", Code: "target_changed"})
	}
	var previous string
	if idx := m.index(op.BundleID); idx >= 0 {
		previous = m.Installations[idx].SignedID
	}
	// Reading a remote archive can take minutes. The durable active operation
	// pins both the requested IPA and its previous installation meanwhile.
	a.mu.Unlock()
	staging := filepath.Join(m.spool, "staging")
	err = m.prepare(ctx, op, previous, staging)
	a.mu.Lock()
	if err != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if errors.Is(err, errAddonList) {
			return finish(jobs.Result{Status: "needs_attention", Code: "addons_unconfirmed"})
		}
		return errors.Join(fmt.Errorf("prepare IPA: %w", err), finish(jobs.Result{Status: "retry", Code: "archive_unavailable"}))
	}
	next := m.ledger.clone()
	next.Operations[0].Status = "running"
	if err = m.save(next); err != nil {
		return err
	}
	if err = os.Rename(staging, filepath.Join(m.spool, jobs.Ready)); err != nil {
		return err
	}
	return jobs.SyncDir(m.spool)
}

var errAddonList = errors.New("cannot verify the release's add-on list")

func (m *manager) prepare(ctx context.Context, op operation, previous, staging string) error {
	app, err := m.api.catalog.Get(op.AppID)
	if err != nil {
		return err
	}
	if app.BundleID != op.BundleID {
		return errors.New("IPA metadata changed")
	}
	req := jobs.Request{Options: op.Options, Automatic: op.Automatic, ID: op.ID, Action: op.Action, AppID: app.ID, BundleID: app.BundleID, Version: app.Version, Build: app.Build, InstalledBundleID: previous}
	if op.Options != nil && len(op.Options.RemovedAddons) > 0 {
		// Use this release's folders, not the original release's. The
		// worker checks the actual extraction against this list before
		// signing. An empty list is valid, but an unknown list is not.
		if app.Addons == nil {
			return errAddonList
		}
		req.ExpectedAddons = app.Addons
	}
	src, err := m.api.catalog.ArchiveContext(ctx, op.AppID)
	if err != nil {
		return err
	}
	defer src.Close()
	if err = os.RemoveAll(staging); err != nil {
		return err
	}
	if err = os.Mkdir(staging, 0700); err != nil {
		return err
	}
	file, err := os.OpenFile(filepath.Join(staging, "app.ipa"), os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	n, err := io.Copy(file, src)
	if err == nil && n != app.SizeBytes {
		err = errors.New("incomplete IPA")
	}
	if err == nil {
		err = file.Sync()
	}
	if err = errors.Join(err, file.Close()); err != nil {
		return err
	}
	if err = jobs.Write(filepath.Join(staging, "request.json"), req); err != nil {
		return err
	}
	return jobs.Write(filepath.Join(staging, "target.json"), jobs.Target{SigningTeam: op.SigningTeam, DeviceID: op.DeviceID, StartBy: time.Now().UTC().Add(5 * time.Minute)})
}
