package main

import (
	"context"
	"crypto/sha256"
	"fmt"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	"sidelight-api/internal/jobs"
)

func check(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func TestClaimsNeverReplay(t *testing.T) {
	t.Setenv("SIDELIGHT_ALLOW_DEVICE_WRITES", "0")
	t.Setenv("SIDELIGHT_TEAM_ID", "ABCDE12345")
	t.Setenv("SIDELIGHT_DEVICE_ADDRESS", "100.64.0.1")
	w := worker{state: t.TempDir(), spool: t.TempDir()}
	if w.device().Ready {
		t.Fatal("missing setup permitted a device write")
	}
	for _, name := range []string{"enrollment/ipad.plist", "enrollment/approved-server.json", "config/Sidelight/accounts.json"} {
		path := filepath.Join(w.state, name)
		check(t, os.MkdirAll(filepath.Dir(path), 0700))
		check(t, os.WriteFile(path, []byte(`{"selected_account":"user","accounts":{"user":{"team_id":"ABCDE12345"},"other":{"team_id":"ABCDE12346"}}}`), 0600))
	}
	if w.device().Ready {
		t.Fatal("no write permission")
	}
	t.Setenv("SIDELIGHT_ALLOW_DEVICE_WRITES", "1")
	if !w.device().Ready {
		t.Fatal("setup not recognized")
	}
	d := w.device()
	calls := 0
	w.execute = func(ctx context.Context, state, dir, team string) jobs.Result {
		calls++
		return jobs.Result{Status: "succeeded", Code: "installed", InstalledBundleID: "test.example.ABCDE12345", ExpiresAt: time.Now().Add(time.Hour)}
	}
	ready, running := filepath.Join(w.spool, jobs.Ready), filepath.Join(w.spool, jobs.Running)
	data := []byte("ipa")
	prepare := func(validUntil time.Time) {
		check(t, os.Mkdir(ready, 0700))
		check(t, jobs.Write(filepath.Join(ready, "request.json"), jobs.Request{ID: "op", Action: "install", AppID: fmt.Sprintf("%x", sha256.Sum256(data))}))
		check(t, jobs.Write(filepath.Join(ready, "target.json"), jobs.Target{DeviceID: d.ID, SigningTeam: d.SigningTeam, StartBy: validUntil}))
		check(t, os.WriteFile(filepath.Join(ready, "app.ipa"), data, 0600))
	}
	verify := func(code string, total int) {
		for range 2 {
			check(t, w.step(t.Context()))
		}
		var r jobs.Receipt
		check(t, jobs.Read(filepath.Join(running, "receipt.json"), &r))
		if r.ID != "op" || r.Code != code || calls != total {
			t.Fatalf("result=%+v calls=%d", r, calls)
		}
		check(t, os.RemoveAll(running))
	}
	expiry := time.Now().Add(time.Hour)
	prepare(expiry)
	check(t, os.Rename(ready, running))
	verify("worker_interrupted", 0)
	prepare(expiry)
	check(t, os.WriteFile(filepath.Join(ready, "app.ipa"), []byte("wrong"), 0600))
	verify("ipa_mismatch", 0)
	prepare(time.Now().Add(-time.Minute))
	verify("worker_unavailable", 0)
	prepare(expiry)
	t.Setenv("SIDELIGHT_TEAM_ID", "ABCDE12346")
	verify("target_changed", 0)
	t.Setenv("SIDELIGHT_TEAM_ID", "ABCDE12345")
	prepare(expiry)
	verify("installed", 1)
}

func TestGracefulStopKeepsVerifiedResult(t *testing.T) {
	const key = "SIDELIGHT_EXECUTOR_TEST_RESULT"
	if file := os.Getenv(key); file != "" {
		c := make(chan os.Signal, 1)
		signal.Notify(c, syscall.SIGTERM)
		check(t, os.WriteFile(file+".started", nil, 0600))
		<-c
		check(t, jobs.Write(file, jobs.Result{Status: "retry", Code: "interrupted"}))
		return
	}
	path := filepath.Join(t.TempDir(), "result.json")
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestGracefulStopKeepsVerifiedResult$")
	cmd.Env = append(os.Environ(), key+"="+path)
	cmd.Cancel = func() error { return cmd.Process.Signal(syscall.SIGTERM) }
	cmd.WaitDelay = 5 * time.Second
	go func() {
		for ctx.Err() == nil {
			if _, err := os.Stat(path + ".started"); err == nil {
				cancel()
				return
			}
			time.Sleep(10 * time.Millisecond)
		}
	}()
	if r := runExecutor(cmd, path); r.Status != "retry" || r.Code != "interrupted" {
		t.Fatal(r)
	}
	if r := runExecutor(cmd, path); r.Code != "receipt_invalid" {
		t.Fatal("trusted a stale receipt")
	}
}
