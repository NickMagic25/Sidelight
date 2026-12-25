package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"sidelight-api/internal/jobs"
)

const (
	accountStub   = "SIDELIGHT_TEST_ACCOUNT_PROCESS"
	accountMarker = "fake-password-marker"
	loginCode     = "170042"
)

func loginRequest() jobs.AccountRequest {
	return jobs.AccountRequest{Action: "login", Email: "test@example.invalid", Password: accountMarker}
}

// The test process stands in for sidelight-enroll. No live Apple account,
// device, environment or host configuration is available to this helper.
func TestAccountProcess(t *testing.T) {
	mode := os.Getenv(accountStub)
	if mode == "" {
		return
	}
	dec := json.NewDecoder(os.Stdin)
	dec.DisallowUnknownFields()
	var first jobs.AccountRequest
	if dec.Decode(&first) != nil {
		os.Exit(2)
	}
	if first == (jobs.AccountRequest{Action: "accounts"}) {
		fmt.Println(`{"status":"ok","accounts":[]}`)
		os.Exit(0)
	}
	if first != loginRequest() || strings.Contains(strings.Join(append(os.Environ(), os.Args...), " "), accountMarker) {
		os.Exit(3)
	}
	// Deliberately noisy failures must not become a log or API response.
	fmt.Fprintln(os.Stderr, first.Password, loginCode)
	switch mode {
	case "malformed":
		fmt.Println(first.Password)
	case "unexpected":
		fmt.Println(`{"status":"ok","accounts":[],"code":"fake-password-marker"}`)
	case "issued-id":
		fmt.Printf(`{"status":"challenge","method":"device","phones":[],"challengeId":"%s"}`+"\n", strings.Repeat("b", 64))
	case "oversize":
		fmt.Println(strings.Repeat("x", jobs.MaxAccountReply+1))
	case "failed-exit":
		fmt.Println(`{"status":"ok","accounts":[]}`)
		os.Exit(4)
	case "wait":
		time.Sleep(20 * time.Second)
	case "flow":
		method, reason := "device", ""
		for {
			phones := []jobs.Phone{{ID: "3", Ending: "42"}}
			err := json.NewEncoder(os.Stdout).Encode(jobs.AccountReply{Status: "challenge", Method: method, Phones: &phones, Code: reason})
			var next jobs.AccountRequest
			if err != nil || dec.Decode(&next) != nil {
				os.Exit(5)
			}
			// Only the selected value crosses stdin, never a challenge ID or a repeated password.
			switch next {
			case jobs.AccountRequest{Action: "sms", PhoneID: "3"}:
				method, reason = "sms", ""
			case jobs.AccountRequest{Action: "code", Code: "000000"}:
				reason = "code_refused"
			case jobs.AccountRequest{Action: "code", Code: loginCode}:
				fmt.Println(`{"status":"ok","accounts":[{"id":"test","email":"test@example.invalid","teamId":"ABCDE12345","selected":true,"expired":false}]}`)
				os.Exit(0)
			default:
				os.Exit(6)
			}
		}
	}
	os.Exit(0)
}

func fakeAccountControl(t *testing.T, mode, dir string) *accountControl {
	t.Helper()
	exe, err := os.Executable()
	check(t, err)
	c := &accountControl{command: func(ctx context.Context, _ string) *exec.Cmd {
		cmd := exec.CommandContext(ctx, exe, "-test.run=^TestAccountProcess$")
		cmd.Env = []string{accountStub + "=" + mode, "GORACE=atexit_sleep_ms=0"}
		cmd.Dir = dir
		return cmd
	}}
	t.Cleanup(c.discard)
	return c
}

func TestAccountSocketChallengeRoundTrip(t *testing.T) {
	dir, err := os.MkdirTemp("", "sl-")
	check(t, err)
	defer os.RemoveAll(dir)
	path := filepath.Join(dir, jobs.AccountSocket)
	var logs bytes.Buffer
	defer log.SetOutput(log.Writer())
	log.SetOutput(&logs)
	c := fakeAccountControl(t, "flow", dir)
	check(t, os.WriteFile(path, []byte("owner"), 0600))
	if stop, err := serveControl(t.Context(), path, c.handle); err == nil {
		stop()
		t.Fatal("overwrote a regular file")
	}
	saved, err := os.ReadFile(path)
	check(t, err)
	if string(saved) != "owner" {
		t.Fatal("changed the existing file")
	}
	check(t, os.Remove(path))
	stop, err := serveControl(t.Context(), path, c.handle)
	check(t, err)
	defer stop()
	info, err := os.Stat(path)
	check(t, err)
	if info.Mode().Perm() != 0600 || info.Mode()&os.ModeSocket == 0 {
		t.Fatal("account socket not private")
	}
	ask := func(req jobs.AccountRequest) jobs.AccountReply {
		t.Helper()
		conn, err := net.DialTimeout("unix", path, 5*time.Second)
		check(t, err)
		defer conn.Close()
		check(t, conn.SetDeadline(time.Now().Add(10*time.Second)))
		check(t, json.NewEncoder(conn).Encode(req))
		data, err := io.ReadAll(conn)
		check(t, err)
		if bytes.Contains(data, []byte(accountMarker)) || bytes.Contains(data, []byte(`"`+loginCode+`"`)) {
			t.Fatal("returned credentials")
		}
		var r jobs.AccountReply
		check(t, json.Unmarshal(data, &r))
		return r
	}
	first := ask(loginRequest())
	if first.Status != "challenge" || first.Method != "device" || len(first.ChallengeID) != 64 || first.Phones == nil || len(*first.Phones) != 1 || (*first.Phones)[0].Ending != "42" {
		t.Fatal("missing device challenge")
	}
	if list := ask(jobs.AccountRequest{Action: "accounts"}); list.Accounts == nil || len(*list.Accounts) != 0 {
		t.Fatal("account list unavailable during sign-in")
	}
	if got := ask(jobs.AccountRequest{Action: "logout", AccountID: "test"}); got != jobs.AccountError("busy") {
		t.Fatal("changed account during sign-in")
	}
	sms := ask(jobs.AccountRequest{Action: "sms", ChallengeID: first.ChallengeID, PhoneID: "3"})
	if sms.Method != "sms" || sms.ChallengeID == first.ChallengeID || len(sms.ChallengeID) != 64 {
		t.Fatal("SMS challenge not rotated")
	}
	if got := ask(jobs.AccountRequest{Action: "cancel", ChallengeID: first.ChallengeID}); got != jobs.AccountError("challenge_expired") {
		t.Fatal("stale prompt cancelled another challenge")
	}
	retry := ask(jobs.AccountRequest{Action: "code", ChallengeID: sms.ChallengeID, Code: "000000"})
	if retry.Method != "sms" || retry.Code != "code_refused" || retry.ChallengeID == sms.ChallengeID {
		t.Fatal("wrong code did not offer a fresh retry")
	}
	answer := jobs.AccountRequest{Action: "code", ChallengeID: retry.ChallengeID, Code: loginCode}
	done := ask(answer)
	if done.Status != "ok" || done.Accounts == nil || len(*done.Accounts) != 1 || !(*done.Accounts)[0].Selected {
		t.Fatal("failed to finish the original exchange")
	}
	if ask(answer) != jobs.AccountError("challenge_expired") {
		t.Fatal("accepted a replay")
	}
	if strings.Contains(logs.String(), accountMarker) || strings.Contains(logs.String(), loginCode) {
		t.Fatal("logged credentials")
	}
	files, err := os.ReadDir(dir)
	check(t, err)
	if len(files) != 1 || files[0].Name() != jobs.AccountSocket {
		t.Fatal("credentials or session spooled to disk")
	}
}

func TestAccountReplacementCancelAndExpiry(t *testing.T) {
	ctx := t.Context()
	dir := t.TempDir()
	c := fakeAccountControl(t, "flow", dir)
	ask := func(q jobs.AccountRequest) jobs.AccountReply { return c.handle(ctx, ctx, q) }
	first := ask(loginRequest())
	old := c.pending
	next := ask(loginRequest())
	if old == nil || old.cmd.ProcessState == nil || c.pending == nil || next.ChallengeID == first.ChallengeID {
		t.Fatal("replacement left a helper behind or reused the prompt")
	}
	active := c.pending
	result := ask(jobs.AccountRequest{Action: "cancel", ChallengeID: next.ChallengeID})
	if result.Status != "ok" || result.Accounts == nil || c.pending != nil || active.cmd.ProcessState == nil {
		t.Fatal("cancel did not stop the helper and reload accounts")
	}
	waiting := ask(loginRequest())
	active = c.pending
	if active == nil {
		t.Fatal("login failed")
	}
	// The login holds no mutex between HTTP requests. A pending challenge
	// must still keep the signing process from starting.
	ready := filepath.Join(dir, jobs.Ready)
	check(t, os.Mkdir(ready, 0700))
	check(t, (worker{spool: dir, control: c}).step(ctx))
	if _, err := os.Stat(ready); err != nil {
		t.Fatal("job claimed during two-factor prompt")
	}
	// Exercise the real expiry check without waiting three minutes.
	active.expires = time.Now().Add(-time.Second)
	late := ask(jobs.AccountRequest{Action: "code", ChallengeID: waiting.ChallengeID, Code: loginCode})
	if late != jobs.AccountError("challenge_expired") || c.pending != nil || active.cmd.ProcessState == nil {
		t.Fatal("expired challenge still active")
	}
}

func TestAccountActiveRequestBlocksSigningAndStopsOnDisconnect(t *testing.T) {
	ctx := t.Context()
	dir := t.TempDir()
	c := fakeAccountControl(t, "wait", dir)
	started := make(chan struct{}, 1)
	command := c.command
	c.command = func(ctx context.Context, action string) *exec.Cmd {
		started <- struct{}{}
		return command(ctx, action)
	}
	request, cancel := context.WithCancel(ctx)
	defer cancel()
	done := make(chan jobs.AccountReply, 1)
	go func() { done <- c.handle(ctx, request, loginRequest()) }()
	select {
	case <-started:
	case <-time.After(5 * time.Second):
		t.Fatal("login never started")
	}
	if got := c.handle(ctx, ctx, jobs.AccountRequest{Action: "accounts"}); got != jobs.AccountError("busy") {
		t.Fatal("accepted concurrent account request")
	}
	ready := filepath.Join(dir, jobs.Ready)
	check(t, os.Mkdir(ready, 0700))
	w := worker{spool: dir, control: c}
	check(t, w.step(ctx))
	if _, err := os.Stat(ready); err != nil {
		t.Fatal("device operation started during sign-in")
	}
	cancel()
	select {
	case out := <-done:
		if out.Status != "error" || c.pending != nil {
			t.Fatal("cancelled request left a challenge")
		}
	case <-time.After(5 * time.Second):
		t.Fatal("disconnect did not interrupt the helper")
	}
	if list := c.handle(ctx, ctx, jobs.AccountRequest{Action: "accounts"}); list.Accounts == nil {
		t.Fatal("disconnect left the worker busy")
	}
}

func TestAccountHelperFailureIsClosed(t *testing.T) {
	broken := accountControl{command: func(ctx context.Context, _ string) *exec.Cmd {
		return exec.CommandContext(ctx, filepath.Join(t.TempDir(), "missing"))
	}}
	if out := broken.handle(t.Context(), t.Context(), loginRequest()); out != jobs.AccountError("worker_unavailable") {
		t.Fatal("failed start did not report worker unavailable")
	}
	if out := broken.handle(t.Context(), t.Context(), jobs.AccountRequest{Action: "accounts", Password: accountMarker}); out != jobs.AccountError("invalid_request") {
		t.Fatal("unexpected credentials reached the command")
	}
	for _, mode := range []string{"malformed", "unexpected", "issued-id", "oversize", "failed-exit"} {
		t.Run(mode, func(t *testing.T) {
			c := fakeAccountControl(t, mode, t.TempDir())
			got := c.handle(t.Context(), t.Context(), loginRequest())
			if got != jobs.AccountError("internal_error") || c.pending != nil {
				t.Fatal("accepted failed helper response")
			}
		})
	}
}
