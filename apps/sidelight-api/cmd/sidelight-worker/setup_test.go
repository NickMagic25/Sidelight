package main

import (
	"context"
	"crypto/sha256"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"

	"sidelight-api/internal/jobs"
)

func TestWebProbeSavesOnlyVerifiedAddress(t *testing.T) {
	const key = "SIDELIGHT_TEST_SETUP_OUTCOME"
	if out := os.Getenv(key); out != "" {
		fmt.Println(out)
		os.Exit(0)
	}
	t.Setenv("SIDELIGHT_ALLOW_WEB_SETUP", "0")
	t.Setenv("SIDELIGHT_DEVICE_ADDRESS", "")
	state := t.TempDir()
	check(t, os.Mkdir(filepath.Join(state, "enrollment"), 0700))
	for _, name := range []string{"ipad.plist", "approved-server.json"} {
		check(t, os.WriteFile(filepath.Join(state, "enrollment", name), []byte("stand-in"), 0600))
	}
	result := `{"outcome":"succeeded"}`
	s := setupControl{worker: worker{state: state, control: &accountControl{}}, command: func(ctx context.Context) *exec.Cmd {
		cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestWebProbeSavesOnlyVerifiedAddress$")
		cmd.Env = append(os.Environ(), key+"="+result)
		return cmd
	}}
	probe := func(addr string) jobs.SetupReply {
		r := s.handle(t.Context(), t.Context(), jobs.SetupRequest{Action: "probe", Address: addr})
		if r.Status == "error" {
			return r
		}
		s.wg.Wait()
		return s.handle(t.Context(), t.Context(), jobs.SetupRequest{Action: "status", ID: r.ID})
	}
	if r := probe("100.64.0.1"); r.Code != "not_configured" {
		t.Fatal("setup enabled by default", r)
	}
	t.Setenv("SIDELIGHT_ALLOW_WEB_SETUP", "1")
	if r := probe("127.0.0.1"); r.Code != "invalid_request" {
		t.Fatal("accepted non-tailnet address", r)
	}
	if r := probe("100.64.0.1"); r.Outcome != "succeeded" || r.Address != "100.64.0.1" {
		t.Fatal("verified address not saved", r)
	}
	result = `{"outcome":"failed","code":"device_identity_mismatch"}`
	if r := probe("100.64.0.2"); r.Outcome != "failed" || r.Code != "device_identity_mismatch" || r.Address != "100.64.0.1" {
		t.Fatal("failed probe changed target", r)
	}
	t.Setenv("SIDELIGHT_DEVICE_ADDRESS", "100.64.0.3")
	if r := probe("100.64.0.2"); r.Code != "address_pinned" || deviceAddress(state) != "100.64.0.3" {
		t.Fatal("overrode deployment address")
	}
	for _, bad := range []string{"https://login.tailscale.com.example/auth", "https://login.tailscale.com@store.example/login", "http://login.tailscale.com/test", "https://example.com@login.tailscale.com/test"} {
		if jobs.SafeLoginURL(bad) {
			t.Fatal("untrusted login destination", bad)
		}
	}
}

func TestSelectedTeamOnlyChangesNewInstalls(t *testing.T) {
	t.Setenv("SIDELIGHT_DEVICE_ADDRESS", "100.64.0.1")
	t.Setenv("SIDELIGHT_ALLOW_DEVICE_WRITES", "1")
	t.Setenv("SIDELIGHT_TEAM_ID", "")
	w := worker{state: t.TempDir()}
	for _, name := range []string{"enrollment/ipad.plist", "enrollment/approved-server.json", "config/Sidelight/accounts.json"} {
		path := filepath.Join(w.state, name)
		check(t, os.MkdirAll(filepath.Dir(path), 0700))
		check(t, os.WriteFile(path, []byte("stand-in"), 0600))
	}
	selectTeam := func(name string) {
		path := filepath.Join(w.state, "config", "Sidelight", "accounts.json")
		check(t, os.WriteFile(path, fmt.Appendf(nil, `{"selected_account":%q,"accounts":{"a":{"team_id":"ABCDE12345"},"b":{"team_id":"ABCDE12346"}}}`, name), 0600))
	}
	selectTeam("a")
	d := w.device()
	if !d.Ready || d.SigningTeam != "ABCDE12345" {
		t.Fatal(d)
	}
	dir := t.TempDir()
	data := []byte("app")
	check(t, os.WriteFile(filepath.Join(dir, "app.ipa"), data, 0600))
	check(t, jobs.Write(filepath.Join(dir, "target.json"), jobs.Target{DeviceID: d.ID, SigningTeam: d.SigningTeam, StartBy: time.Now().Add(time.Minute)}))
	selectTeam("b")
	if v := w.device(); v.ID != d.ID || v.SigningTeam != "ABCDE12346" {
		t.Fatal(v)
	}
	called := false
	w.execute = func(_ context.Context, _, _, team string) jobs.Result {
		called = true
		if team != d.SigningTeam {
			t.Fatal("selected account took over a refresh")
		}
		return jobs.Result{Status: "retry", Code: "device_unreachable"}
	}
	req := jobs.Request{ID: "op", AppID: fmt.Sprintf("%x", sha256.Sum256(data)), Action: "install"}
	if r := w.perform(t.Context(), dir, req); called || r.Code != "target_changed" {
		t.Fatal("stale first install", r)
	}
	req.Action = "refresh"
	req.InstalledBundleID = "org.example." + d.SigningTeam
	if r := w.perform(t.Context(), dir, req); !called || r.Code != "device_unreachable" {
		t.Fatal("old app not refreshed under its own team", r)
	}
}
