// Command sidelight-worker consumes one signed-device operation at a time.
// It has no listener and no access to the API token or the library backend.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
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
	"syscall"
	"time"

	"sidelight-api/internal/jobs"
)

var teamID = regexp.MustCompile("^[A-Z0-9]{10}$")

type worker struct {
	spool, state string
	execute      func(context.Context, string, string) jobs.Result
}

// Bind queued work to the *particular* pairing and signing team. A changed
// address is fine, a replacement device must never inherit a renewal list.
func (w worker) device() jobs.Device {
	d := jobs.Device{ID: "setup", Name: "iPad", Reason: "Complete USB enrollment in desktop Settings."}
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
	if _, err := os.Stat(filepath.Join(enrollment, "approved-server.json")); err != nil {
		d.Reason = "Link the worker to Tailscale on the server."
	} else if _, err := os.Stat(filepath.Join(w.state, "config", "Sidelight", "accounts.json")); err != nil {
		d.Reason = "Sign in to Apple on the server."
	} else if _, err := netip.ParseAddr(os.Getenv("SIDELIGHT_DEVICE_ADDRESS")); err != nil || !teamID.MatchString(team) {
		d.Reason = "Configure the iPad address and signing team on the server."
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

func execute(ctx context.Context, state, dir string) jobs.Result {
	ctx, cancel := context.WithTimeout(ctx, 32*time.Minute)
	defer cancel()
	result := filepath.Join(dir, "result.json")
	cmd := exec.CommandContext(ctx, "/usr/local/bin/sidelight-enroll", "execute", filepath.Join(state, "enrollment"), filepath.Join(dir, "request.json"), filepath.Join(dir, "app.ipa"), result)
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
	return w.execute(ctx, w.state, dir).Checked(req.Action, time.Now())
}

// The rename is the point of no automatic replay. If this process dies after
// claiming a job, the next process cannot distinguish a crash before an
// install from one just after an install. It can only report uncertainty.
func (w worker) step(ctx context.Context) error {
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
