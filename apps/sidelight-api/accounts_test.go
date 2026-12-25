package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"sidelight-api/internal/catalog"
	"sidelight-api/internal/jobs"
)

const accountsPath = "/api/v1/accounts"
const sampleLogin = `{"action":"login","email":"test@example.invalid","password":"fake-password-marker"}`

func TestAccountsAuthAndOrigin(t *testing.T) {
	// With no worker configured, only authorized requests make it to the 501.
	h := testAPI(t, t.TempDir(), 1024)
	const host = "library.example:8443"
	const origin = "https://" + host
	for _, tc := range []struct {
		name, host, auth, origin string
		status                   int
	}{
		{"anonymous", host, "", origin, 401},
		{"wrong", host, "wrong", origin, 401},
		{"basic", host, "basic", origin, 501},
		{"missing marker", host, "unmarked", origin, 403},
		{"missing origin", host, "basic", "", 403},
		{"cross site", host, "basic", "https://other.example:8443", 403},
		{"wrong port", host, "basic", "https://library.example", 403},
		{"user info", host, "basic", "https://user@" + host, 403},
		{"duplicate", host, "basic", origin, 403},
		{"http", host, "basic", "http://" + host, 403},
		{"local", "localhost:8080", "basic", "http://localhost:8080", 501},
		{"ipv4", "127.0.0.1:8080", "basic", "http://127.0.0.1:8080", 501},
		{"ipv6", "[::1]", "basic", "http://[::1]", 501},
		{"native", host, "bearer", "", 501},
		{"cross site bearer", host, "bearer", "https://other.example", 403},
		{"http bearer", host, "bearer", "http://" + host, 403},
	} {
		t.Run(tc.name, func(t *testing.T) {
			// A TLS gateway forwards the original host and Origin over HTTP.
			r := httptest.NewRequest("POST", "http://"+tc.host+accountsPath, strings.NewReader(sampleLogin))
			r.Header.Set("Content-Type", "application/json")
			r.Header.Set("X-Forwarded-Proto", "https")
			if tc.origin != "" {
				r.Header.Add("Origin", tc.origin)
			}
			if tc.name == "duplicate" {
				r.Header.Add("Origin", tc.origin)
			}
			switch tc.auth {
			case "basic", "unmarked":
				r.SetBasicAuth("sidelight", fakeToken)
				if tc.auth == "basic" {
					r.Header.Set("X-Sidelight-Client", "web")
				}
			case "bearer":
				r.Header.Set("Authorization", "Bearer "+fakeToken)
			case "wrong":
				r.Header.Set("Authorization", "Bearer wrong")
			}
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			if w.Code != tc.status || w.Header().Get("Cache-Control") != "no-store" {
				t.Fatalf("status %d, expected %d with no-store", w.Code, tc.status)
			}
		})
	}
}

func accountAPI(t *testing.T, spool string) http.Handler {
	t.Helper()
	store, err := catalog.Open(t.TempDir())
	must(t, err)
	t.Cleanup(func() { must(t, store.Close()) })
	h, err := routesWithManager(store, fakeToken, 1024, &manager{spool: spool})
	must(t, err)
	return h
}

func TestAccountsRejectInvalidControlBeforeDial(t *testing.T) {
	// An absent socket distinguishes invalid input (400) from a dial (503).
	h := accountAPI(t, t.TempDir())
	const mime = "application/json"
	request(t, h, "POST", accountsPath, fakeToken, mime, []byte(sampleLogin), 503)
	request(t, h, "POST", accountsPath+"?x=1", fakeToken, mime, []byte(sampleLogin), 400)
	request(t, h, "POST", accountsPath, fakeToken, "text/plain", []byte(sampleLogin), 400)
	for _, body := range []string{
		sampleLogin + "{}",
		sampleLogin + strings.Repeat(" ", jobs.MaxAccountRequest),
		`{"action":"accounts","extra":true}`,
		`{"action":"inventory","password":"fake-password-marker"}`,
		`{"action":"login","email":"test@example.invalid"}`,
		`{"action":"login","email":"  ","password":"fake-password-marker"}`,
		`{"action":"login","email":"x","password":"` + strings.Repeat("p", 4097) + `"}`,
		`{"action":"code","code":"123456","challengeId":"wrong"}`,
		`{"action":"cancel","challengeId":"` + strings.Repeat("a", 64) + `","code":"123456"}`,
		`{"action":"sms","challengeId":"` + strings.Repeat("a", 64) + `"}`,
		`{"action":"team","accountId":"id","teamId":"bad"}`,
		`{"action":"select"}`,
		`{"action":"execute"}`,
	} {
		w := request(t, h, "POST", accountsPath, fakeToken, mime, []byte(body), 400)
		if strings.Contains(w.Body.String(), "fake-password-marker") || strings.Contains(w.Body.String(), "123456") {
			t.Fatal("error echoed request credentials")
		}
	}
}

func TestAccountListsAreSpecificToEachAction(t *testing.T) {
	off := false
	for _, tc := range []struct {
		action string
		result jobs.AccountReply
	}{
		{"teams", jobs.AccountReply{Status: "ok", Teams: &[]jobs.Team{}}},
		{"appIds", jobs.AccountReply{Status: "ok", AppIDs: &[]jobs.AppID{}}},
		{"certificates", jobs.AccountReply{Status: "ok", Certificates: &[]jobs.Certificate{}}},
		{"inventory", jobs.AccountReply{Status: "ok", Apps: &[]jobs.InstalledApp{}, Profiles: &[]jobs.Profile{}}},
		{"inventory", jobs.AccountReply{Status: "ok", Apps: &[]jobs.InstalledApp{{ExpiresAt: "2030-06-15T00:00:00Z"}}, Profiles: &[]jobs.Profile{{Old: true}}, Model: "iPhone", System: "iOS 18", DeveloperMode: &off}},
	} {
		if !tc.result.Valid(tc.action) || tc.result.Valid("login") {
			t.Errorf("wrong result shape for %s", tc.action)
		}
		tc.result.Accounts = &[]jobs.Account{}
		if tc.result.Valid(tc.action) || tc.result.Valid("accounts") {
			t.Errorf("accepted unrelated fields for %s", tc.action)
		}
	}
}

func TestAccountsRelayWithholdsCredentialsAndMalformedReplies(t *testing.T) {
	// Keep the path short enough for Darwin's Unix socket limit.
	dir, err := os.MkdirTemp("", "sl-")
	must(t, err)
	defer os.RemoveAll(dir)
	h := accountAPI(t, dir)
	l, err := net.Listen("unix", filepath.Join(dir, jobs.AccountSocket))
	must(t, err)
	defer l.Close()
	var logs bytes.Buffer
	defer log.SetOutput(log.Writer())
	log.SetOutput(&logs)
	id := strings.Repeat("b", 64)
	challenge := `{"status":"challenge","method":"device","phones":[]`
	for _, tc := range []struct {
		name, reply string
		status      int
	}{
		{"ok", `{"status":"ok","accounts":[]}`, 200},
		{"challenge", challenge + `,"challengeId":"` + id + `"}`, 200},
		{"safe error", `{"status":"error","code":"credentials_refused"}`, 200},
		{"raw", "fake-password-marker", 502},
		{"unknown field", `{"status":"ok","accounts":[{"session":"fake-password-marker"}]}`, 502},
		{"raw error", `{"status":"error","code":"fake-password-marker"}`, 502},
		{"success with code", `{"status":"ok","accounts":[],"code":"fake-password-marker"}`, 502},
		{"device details with login", `{"status":"ok","accounts":[],"model":"fake-password-marker"}`, 502},
		{"error with method", `{"status":"error","code":"busy","method":"fake-password-marker"}`, 502},
		{"missing challenge ID", challenge + "}", 502},
		{"short challenge ID", challenge + `,"challengeId":"short"}`, 502},
		{"unexpected accounts", challenge + `,"challengeId":"` + id + `","accounts":[]}`, 502},
		{"wrong result", `{"status":"ok","profiles":[],"apps":[]}`, 502},
		{"trailing", `{"status":"ok","accounts":[]}{}`, 502},
		{"oversize", `{"status":"ok","accounts":[]}` + strings.Repeat(" ", jobs.MaxAccountReply), 502},
	} {
		t.Run(tc.name, func(t *testing.T) {
			received := make(chan string, 1)
			must(t, l.(*net.UnixListener).SetDeadline(time.Now().Add(5*time.Second)))
			go func() {
				conn, err := l.Accept()
				if err != nil {
					received <- ""
					return
				}
				defer conn.Close()
				_ = conn.SetDeadline(time.Now().Add(5 * time.Second))
				line, _ := bufio.NewReader(conn).ReadString('\n')
				received <- line
				_, _ = io.WriteString(conn, tc.reply)
			}()
			req := httptest.NewRequest("POST", "http://library.example"+accountsPath, strings.NewReader(" \n"+sampleLogin))
			req.SetBasicAuth("sidelight", fakeToken)
			req.Header.Set("Content-Type", "application/json; charset=utf-8")
			req.Header.Set("Origin", "https://library.example")
			req.Header.Set("X-Sidelight-Client", "web")
			w := httptest.NewRecorder()
			h.ServeHTTP(w, req)
			if <-received != sampleLogin+"\n" {
				t.Fatal("expected only normalized JSON on the private socket")
			}
			if w.Code != tc.status || w.Header().Get("Cache-Control") != "no-store" {
				t.Fatalf("got %d, expected %d and no-store", w.Code, tc.status)
			}
			if strings.Contains(w.Body.String(), "fake-password-marker") || strings.Contains(w.Body.String(), fakeToken) {
				t.Fatal("forwarded credentials to the browser")
			}
			if tc.status == 200 {
				var result jobs.AccountReply
				must(t, json.Unmarshal(w.Body.Bytes(), &result))
				if tc.name == "challenge" && result.ChallengeID != id {
					t.Fatal("challenge ID not preserved")
				}
			}
		})
	}
	if strings.Contains(logs.String(), "fake-password-marker") || strings.Contains(logs.String(), fakeToken) {
		t.Fatal("logged credentials")
	}
	must(t, l.Close())
	files, err := os.ReadDir(dir)
	must(t, err)
	if len(files) != 0 {
		t.Fatal("account exchange wrote files to the jobs volume")
	}
}
