// Command sidelight-worker consumes one signed-device operation at a time.
// It has no network listener and no access to the API token or the library backend.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net/netip"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"regexp"
	"strings"
	"syscall"
	"time"

	"sidelight-api/internal/jobs"
)

var teamID = regexp.MustCompile("^[A-Z0-9]{10}$")

type worker struct {
	spool, state string
	control      *accountControl
	execute      func(context.Context, string, string, string) jobs.Result
}

// Read only the team projection of the local Rust store. The worker passes
// the selected team to execute, which checks the actual saved Apple session.
// A changed address or account selection must not move existing installations.
func teamSelection(path, pin string) (selected string, available bool) {
	file, err := os.Open(path)
	if err != nil {
		return "", false
	}
	defer file.Close()
	var saved struct {
		Selected string `json:"selected_account"`
		Accounts map[string]struct {
			Team string `json:"team_id"`
		} `json:"accounts"`
	}
	if json.NewDecoder(io.LimitReader(file, 4<<20)).Decode(&saved) != nil {
		return "", false
	}
	for id, account := range saved.Accounts {
		if !teamID.MatchString(account.Team) || (pin != "" && pin != account.Team) {
			continue
		}
		available = true
		if pin != "" || id == saved.Selected {
			selected = account.Team
		}
	}
	return
}

// The pairing and an optional deployment pin identify this device. The
// selected team only affects new installs. Other actions use the signed ID.
func (w worker) device() jobs.Device {
	d := jobs.Device{ID: "setup", Name: "iOS device", Reason: "Complete USB enrollment in desktop Settings."}
	enrollment := filepath.Join(w.state, "enrollment")
	record, err := os.ReadFile(filepath.Join(enrollment, "ipad.plist"))
	if err != nil || len(record) == 0 {
		return d
	}
	team := os.Getenv("SIDELIGHT_TEAM_ID")
	digest := sha256.New()
	digest.Write(record)
	digest.Write([]byte{0})
	digest.Write([]byte(team))
	d.ID = hex.EncodeToString(digest.Sum(nil)[:16])
	selected, available := teamSelection(filepath.Join(w.state, "config", "Sidelight", "accounts.json"), team)
	d.SigningTeam = selected
	if _, err := os.Stat(filepath.Join(enrollment, "approved-server.json")); err != nil {
		d.Reason = "Link the worker to Tailscale on the server."
	} else if !available {
		d.Reason = "Sign in to Apple on the server."
	} else if _, err := netip.ParseAddr(deviceAddress(w.state)); err != nil {
		d.Reason = "Configure the iOS device address on the server."
	} else if os.Getenv("SIDELIGHT_ALLOW_DEVICE_WRITES") != "1" {
		d.Reason = "Enable device changes on the server after checking the wireless connection."
	} else {
		d.Ready = true
		d.Reason = ""
	}
	return d
}

func (w worker) pulse() error {
	return jobs.Write(filepath.Join(w.spool, jobs.Heartbeat), jobs.Pulse{Device: w.device(), CheckedAt: time.Now().UTC()})
}

func execute(ctx context.Context, state, dir, team string) jobs.Result {
	ctx, cancel := context.WithTimeout(ctx, 32*time.Minute)
	defer cancel()
	result := filepath.Join(dir, "result.json")
	cmd := exec.CommandContext(ctx, "/usr/local/bin/sidelight-enroll", "execute", filepath.Join(state, "enrollment"), filepath.Join(dir, "request.json"), filepath.Join(dir, "app.ipa"), result)
	cmd.Env = append(os.Environ(), "SIDELIGHT_TEAM_ID="+team, "SIDELIGHT_DEVICE_ADDRESS="+deviceAddress(state))
	cmd.Cancel = func() error { return cmd.Process.Signal(syscall.SIGTERM) }
	cmd.WaitDelay = 25 * time.Second
	// stdin, stdout and stderr stay disconnected. Surface only closed result codes.
	return runExecutor(cmd, result)
}

func runExecutor(cmd *exec.Cmd, result string) jobs.Result {
	// The executor creates exactly one result. Reject stale files before launch.
	if _, err := os.Lstat(result); !errors.Is(err, os.ErrNotExist) {
		return jobs.Result{Status: "uncertain", Code: "receipt_invalid"}
	}
	// CommandContext can return context.Canceled even after a graceful SIGTERM
	// handler successfully published a complete, verified outcome.
	_ = cmd.Run()
	var outcome jobs.Result
	if cmd.ProcessState == nil || !cmd.ProcessState.Success() || jobs.Read(result, &outcome) != nil {
		return jobs.Result{Status: "uncertain", Code: "worker_interrupted"}
	}
	return outcome
}

func (w worker) perform(ctx context.Context, dir string, req jobs.Request) jobs.Result {
	var target jobs.Target
	if jobs.Read(filepath.Join(dir, "target.json"), &target) != nil || req.ID == "" {
		return jobs.Result{Status: "needs_attention", Code: "invalid_request"}
	}
	if time.Now().After(target.StartBy) {
		return jobs.Result{Status: "needs_attention", Code: "worker_unavailable"}
	}
	d := w.device()
	if !d.Ready {
		return jobs.Result{Status: "needs_attention", Code: "worker_unavailable"}
	}
	if target.DeviceID != d.ID {
		return jobs.Result{Status: "needs_attention", Code: "target_changed"}
	}
	team := d.SigningTeam
	if req.Action == "install" {
		// A changed selection while an IPA was being staged must not silently
		// install under a different Apple team.
		if team != target.SigningTeam {
			return jobs.Result{Status: "needs_attention", Code: "target_changed"}
		}
	} else {
		id := req.InstalledBundleID
		idx := strings.LastIndexByte(id, '.')
		if idx < 1 {
			return jobs.Result{Status: "needs_attention", Code: "app_conflict"}
		}
		team = id[idx+1:]
		if pin := os.Getenv("SIDELIGHT_TEAM_ID"); pin != "" && pin != team {
			return jobs.Result{Status: "needs_attention", Code: "target_changed"}
		}
	}
	if !teamID.MatchString(team) {
		return jobs.Result{Status: "needs_attention", Code: "team_unavailable"}
	}
	f, err := os.Open(filepath.Join(dir, "app.ipa"))
	if err != nil {
		return jobs.Result{Status: "retry", Code: "archive_unavailable"}
	}
	digest := sha256.New()
	_, err = io.Copy(digest, f)
	f.Close()
	if err != nil || hex.EncodeToString(digest.Sum(nil)) != req.AppID {
		return jobs.Result{Status: "needs_attention", Code: "ipa_mismatch"}
	}
	return w.execute(ctx, w.state, dir, team).Checked(req.Action, time.Now())
}

// The rename is the point of no automatic replay. If this process dies after
// claiming a job, the next process cannot distinguish a crash before an
// install from one just after an install. It can only report uncertainty.
func (w worker) step(ctx context.Context) error {
	if c := w.control; c != nil {
		if !c.mu.TryLock() {
			return nil
		}
		defer c.mu.Unlock()
		c.expire()
		if c.pending != nil {
			return nil
		}
	}
	dir := filepath.Join(w.spool, jobs.Running)
	receipt := filepath.Join(dir, "receipt.json")
	claimed := false
	if _, err := os.Stat(dir); errors.Is(err, os.ErrNotExist) {
		if err = os.Rename(filepath.Join(w.spool, jobs.Ready), dir); errors.Is(err, os.ErrNotExist) {
			return nil
		} else if err != nil {
			return err
		}
		if err = jobs.SyncDir(w.spool); err != nil {
			return err
		}
		claimed = true
	} else if err != nil {
		return err
	}
	if _, err := os.Stat(receipt); err == nil {
		return nil
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	var req jobs.Request
	if err := jobs.Read(filepath.Join(dir, "request.json"), &req); err != nil {
		// The API may already have consumed the receipt and retired the directory.
		if !claimed && errors.Is(err, os.ErrNotExist) {
			return nil
		}
		return err
	}
	result := jobs.Result{Status: "uncertain", Code: "worker_interrupted"}
	if claimed {
		result = w.perform(ctx, dir, req)
	}
	log.Printf("device operation %s (%s)", result.Status, result.Code)
	return jobs.Write(receipt, jobs.Receipt{ID: req.ID, Result: result})
}

func run(ctx context.Context, w worker) error {
	for _, dir := range []string{w.spool, w.state} {
		info, err := os.Lstat(dir)
		if err != nil || !info.IsDir() || info.Mode().Perm()&0077 != 0 {
			return fmt.Errorf("expected private directory %s", dir)
		}
		lock, err := os.OpenFile(filepath.Join(dir, "worker.lock"), os.O_CREATE|os.O_RDWR, 0600)
		if err != nil {
			return err
		}
		defer lock.Close()
		if syscall.Flock(int(lock.Fd()), syscall.LOCK_EX|syscall.LOCK_NB) != nil {
			return errors.New("another worker is using the volume")
		}
	}
	w.control = &accountControl{command: func(ctx context.Context, action string) *exec.Cmd {
		if action == "inventory" {
			cmd := exec.CommandContext(ctx, enrollBinary, "inventory", filepath.Join(w.state, "enrollment"))
			cmd.Env = append(os.Environ(), "SIDELIGHT_DEVICE_ADDRESS="+deviceAddress(w.state))
			return cmd
		}
		return exec.CommandContext(ctx, enrollBinary, "control")
	}}
	defer w.control.discard()
	closeAccounts, err := serveControl(ctx, filepath.Join(w.spool, jobs.AccountSocket), w.control.handle)
	if err != nil {
		return err
	}
	defer closeAccounts()
	setup := setupControl{worker: w, command: func(ctx context.Context) *exec.Cmd {
		return exec.CommandContext(ctx, enrollBinary, "setup", filepath.Join(w.state, "enrollment"))
	}}
	closeSetup, err := serveControl(ctx, filepath.Join(w.spool, jobs.SetupSocket), setup.handle)
	if err != nil {
		return err
	}
	defer func() { closeSetup(); setup.wg.Wait() }()
	if err := w.pulse(); err != nil {
		return err
	}
	pulseDone := make(chan struct{})
	go func() {
		defer close(pulseDone)
		ticker := time.NewTicker(5 * time.Second)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				if err := w.pulse(); err != nil {
					log.Printf("worker status: %v", err)
				}
			}
		}
	}()
	ticker := time.NewTicker(time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			<-pulseDone
			return os.Remove(filepath.Join(w.spool, jobs.Heartbeat))
		case <-ticker.C:
			if err := w.step(ctx); err != nil {
				log.Printf("device handoff: %v", err)
			}
		}
	}
}

func main() {
	if len(os.Args) != 1 {
		log.Fatal("run this service without arguments")
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	if err := run(ctx, worker{spool: "/jobs", state: "/state", execute: execute}); err != nil {
		log.Fatal(err)
	}
}
