package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
	"syscall"
	"time"

	"sidelight-api/internal/jobs"
)

// Only a successful probe can persist a new address. The administrator's
// explicit pin takes precedence, including for inventory and scheduled work.
func deviceAddress(state string) string {
	if pin := os.Getenv("SIDELIGHT_DEVICE_ADDRESS"); pin != "" {
		return pin
	}
	var addr string
	if jobs.Read(filepath.Join(state, "device-address.json"), &addr) != nil {
		return ""
	}
	return addr
}

type setupControl struct {
	worker
	command func(context.Context) *exec.Cmd
	mu      sync.Mutex
	wg      sync.WaitGroup
	last    jobs.SetupReply
	cancel  context.CancelFunc
}

func setting(name string) bool { return os.Getenv(name) == "1" }

func (s *setupControl) status(id string) jobs.SetupReply {
	has := func(name string) bool {
		f, err := os.Lstat(filepath.Join(s.state, "enrollment", name))
		return err == nil && f.Mode().IsRegular() && f.Size() > 0
	}
	out := jobs.SetupReply{Status: "ok", Enabled: setting("SIDELIGHT_ALLOW_WEB_SETUP"), Step: "idle",
		Enrolled: has("ipad.plist"), Linked: has("approved-server.json"), Address: deviceAddress(s.state),
		DeviceWrites: setting("SIDELIGHT_ALLOW_DEVICE_WRITES"), NewCertificate: setting("SIDELIGHT_ALLOW_NEW_CERTIFICATE")}
	if s.cancel != nil {
		out.Step = s.last.Step
	}
	// Pairing codes and Tailscale links belong to the initiating tab only.
	if id != "" && id == s.last.ID {
		out.ID = id
		out.Outcome, out.Code = s.last.Outcome, s.last.Code
		out.PairingCode, out.LoginURL = s.last.PairingCode, s.last.LoginURL
	}
	return out
}

func (s *setupControl) handle(ctx, request context.Context, r jobs.SetupRequest) jobs.SetupReply {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := s.status(r.ID)
	fail := func(code string) jobs.SetupReply { return jobs.SetupReply{Status: "error", Code: code} }
	if !r.Valid() {
		return fail("invalid_request")
	}
	if r.ID != "" && r.ID != s.last.ID {
		return fail("setup_expired")
	}
	if r.Action == "status" {
		return out
	}
	if !out.Enabled {
		return fail("not_configured")
	}
	if r.Action == "cancel" {
		if s.cancel != nil {
			s.cancel()
		}
		return out
	}
	if (r.Action == "receive") == out.Enrolled || (r.Action == "probe" && !out.Linked) {
		return fail("not_configured")
	}
	if pin := os.Getenv("SIDELIGHT_DEVICE_ADDRESS"); r.Action == "probe" && pin != "" && r.Address != pin {
		return fail("address_pinned")
	}
	if request.Err() != nil || s.cancel != nil || !s.control.mu.TryLock() {
		return fail("busy")
	}
	s.control.expire()
	if s.control.pending != nil {
		s.control.mu.Unlock()
		return fail("busy")
	}
	var id [32]byte
	rand.Read(id[:])
	s.last = jobs.SetupReply{ID: hex.EncodeToString(id[:]), Step: r.Action, Outcome: "working"}
	ctx, s.cancel = context.WithTimeout(ctx, 210*time.Second)
	s.wg.Go(func() {
		defer s.control.mu.Unlock()
		code := s.run(ctx, r)
		s.mu.Lock()
		defer s.mu.Unlock()
		s.last.PairingCode, s.last.LoginURL = "", ""
		switch {
		case code == "":
			s.last.Outcome = "succeeded"
		case ctx.Err() == context.Canceled:
			s.last.Outcome = "cancelled"
		case ctx.Err() != nil:
			s.last.Outcome, s.last.Code = "failed", "time_limit"
		default:
			s.last.Outcome, s.last.Code = "failed", code
		}
		s.cancel()
		s.cancel = nil
	})
	return s.status(s.last.ID)
}

type setupEvent struct {
	PairingCode string `json:"pairingCode,omitempty"`
	LoginURL    string `json:"loginUrl,omitempty"`
	Outcome     string `json:"outcome,omitempty"`
	Code        string `json:"code,omitempty"`
}

func (s *setupControl) run(ctx context.Context, r jobs.SetupRequest) string {
	cmd := s.command(ctx)
	cmd.Cancel = func() error { return cmd.Process.Signal(syscall.SIGTERM) }
	cmd.WaitDelay = 5 * time.Second
	data, err := json.Marshal(r)
	if err != nil {
		return "invalid_request"
	}
	cmd.Stdin = bytes.NewReader(append(data, '\n'))
	out, err := cmd.StdoutPipe()
	if err != nil || cmd.Start() != nil {
		return "internal_error"
	}
	lines := bufio.NewScanner(out)
	lines.Buffer(nil, 4096)
	var end string
	code := "internal_error"
	for lines.Scan() {
		var event setupEvent
		if end != "" || !jobs.DecodeControl(lines.Bytes(), &event) {
			break
		}
		switch {
		case r.Action == "receive" && event.PairingCode != "" && (jobs.SetupReply{Status: "ok", Step: "receive", PairingCode: event.PairingCode}).Valid("status"):
			s.mu.Lock()
			s.last.PairingCode = event.PairingCode
			s.mu.Unlock()
			continue
		case r.Action == "link" && jobs.SafeLoginURL(event.LoginURL):
			s.mu.Lock()
			s.last.LoginURL = event.LoginURL
			s.mu.Unlock()
			continue
		case event.Outcome == "succeeded":
			end = "succeeded"
			continue
		case event.Outcome == "failed":
			end = "failed"
			if jobs.SafeSetupCode(event.Code) {
				code = event.Code
			}
			continue
		}
		break
	}
	if end == "" || lines.Err() != nil {
		_ = cmd.Process.Kill()
	}
	if cmd.Wait() != nil || end != "succeeded" || ctx.Err() != nil {
		return code
	}
	if r.Action == "probe" && os.Getenv("SIDELIGHT_DEVICE_ADDRESS") == "" {
		if jobs.Write(filepath.Join(s.state, "device-address.json"), r.Address) != nil {
			return "save_failed"
		}
	}
	return ""
}
