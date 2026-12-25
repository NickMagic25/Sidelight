package main

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"testing/iotest"
	"time"

	"sidelight-api/internal/catalog"
)

const fakeToken = "test-token"

func testAPI(t *testing.T, dir string, limit int64) http.Handler {
	t.Helper()
	store, err := catalog.Open(dir)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := store.Close(); err != nil {
			t.Error(err)
		}
	})
	h, err := routes(store, fakeToken, limit)
	if err != nil {
		t.Fatal(err)
	}
	return h
}

func request(t *testing.T, h http.Handler, method, path, token, mime string, body []byte, status int) *httptest.ResponseRecorder {
	t.Helper()
	r := httptest.NewRequest(method, path, bytes.NewReader(body))
	if mime != "" {
		r.Header.Set("Content-Type", mime)
	}
	if token != "" {
		r.Header.Set("Authorization", "Bearer "+token)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	if w.Code != status {
		t.Fatalf("%s %s: want %d, got %d", method, path, status, w.Code)
	}
	if w.Header().Get("Cache-Control") != "no-store" {
		t.Fatal("cacheable response")
	}
	if status >= 400 {
		var failure struct {
			Error struct{ Code, Message string }
		}
		if json.Unmarshal(w.Body.Bytes(), &failure) != nil || failure.Error.Code == "" || failure.Error.Message == "" {
			t.Fatal("missing structured error")
		}
	}
	return w
}

func TestPrivateAndManagedTokens(t *testing.T) {
	dir := t.TempDir()
	if _, err := accessToken(dir, "", false); err == nil {
		t.Fatal("the CLI created a token")
	}
	first, err := accessToken(dir, "", true)
	if err != nil || len(first) != 64 {
		t.Fatal("no generated token")
	}
	info, err := os.Stat(filepath.Join(dir, "api-token"))
	if err != nil || info.Mode().Perm() != 0600 {
		t.Fatal("token must be private")
	}
	for _, create := range []bool{false, true} {
		second, err := accessToken(dir, "", create)
		if err != nil || first != second {
			t.Fatal("token did not survive restart")
		}
	}
	managed := filepath.Join(dir, "managed")
	if _, err := accessToken(dir, managed, true); err == nil {
		t.Fatal("did not fail closed on missing secret")
	}
	if err := os.WriteFile(managed, []byte(strings.Repeat("x", 64)), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := accessToken(dir, managed, true); err == nil {
		t.Fatal("accepted invalid token")
	}
	if err := os.WriteFile(managed, []byte(strings.Repeat("1", 64)+"\n"), 0600); err != nil {
		t.Fatal(err)
	}
	if key, err := accessToken(dir, managed, false); err != nil || key != strings.Repeat("1", 64) {
		t.Fatal("managed token failed")
	}
}

func TestPrivateContractAndAuth(t *testing.T) {
	h := testAPI(t, t.TempDir(), 1024)
	for _, path := range []string{"/", "/healthz/", "/healthz/private", "/api/v1/openapi.json/", "/api/v1/openapi.json/extra", "/api/v1/openapi%2ejson", "/unknown", "/api//v1/apps"} {
		request(t, h, "GET", path, "", "", nil, 401)
	}
	for _, path := range []string{"/healthz", "/api/v1/openapi.json"} {
		for _, method := range []string{"GET", "HEAD"} {
			for _, token := range []string{"", "wrong", fakeToken} {
				w := request(t, h, method, path, token, "", nil, 200)
				if w.Header().Get("WWW-Authenticate") != "" {
					t.Fatal("public read required credentials")
				}
			}
		}
		for _, method := range []string{"POST", "PUT", "DELETE", "OPTIONS", "PATCH"} {
			request(t, h, method, path, "", "", nil, 401)
		}
	}
	spec := request(t, h, "GET", "/api/v1/openapi.json", "", "", nil, 200)
	var doc struct {
		Paths map[string]map[string]json.RawMessage
	}
	if err := json.Unmarshal(spec.Body.Bytes(), &doc); err != nil {
		t.Fatal(err)
	}
	if len(doc.Paths) != 17 {
		t.Fatalf("unexpected API routes: %d", len(doc.Paths))
	}
	for path, verbs := range doc.Paths {
		if path == "/healthz" || path == "/openapi.json" {
			for _, method := range []string{"get", "head"} {
				var public struct {
					Security []any `json:"security"`
				}
				if json.Unmarshal(verbs[method], &public) != nil || public.Security == nil || len(public.Security) != 0 {
					t.Fatalf("public %s %s missing security override", method, path)
				}
			}
			continue
		}
		path = strings.ReplaceAll("/api/v1"+path, "{id}", strings.Repeat("1", 64))
		for method := range verbs {
			if method == "parameters" {
				continue
			}
			for _, key := range []string{"", "incorrect"} {
				w := request(t, h, strings.ToUpper(method), path, key, "", nil, 401)
				if w.Header().Get("WWW-Authenticate") == "" {
					t.Fatal("missing challenge")
				}
			}
		}
	}
	request(t, h, "GET", "/api/v1/apps?token="+fakeToken, "", "", nil, 401)
	request(t, h, "GET", "/api/v1/unknown", fakeToken, "", nil, 404)
}

func TestDeviceActionsNeverClaimSuccess(t *testing.T) {
	h := testAPI(t, t.TempDir(), 1024)
	w := request(t, h, "GET", "/api/v1/capabilities", fakeToken, "", nil, 200)
	var caps map[string]any
	if err := json.Unmarshal(w.Body.Bytes(), &caps); err != nil {
		t.Fatal(err)
	}
	if caps["version"] != "v1" || caps["uploadLimitBytes"] != float64(1024) {
		t.Fatal("incorrect capabilities")
	}
	devices := request(t, h, "GET", "/api/v1/devices", fakeToken, "", nil, 200)
	if strings.TrimSpace(devices.Body.String()) != "{\"devices\":[]}" {
		t.Fatal("unexpected devices")
	}
	for _, action := range []string{"install", "update", "refresh"} {
		if caps[action] != false {
			t.Fatalf("%s should be unavailable", action)
		}
		job := []byte(fmt.Sprintf(`{"appId":"%s","deviceId":"mock","action":"%s"}`, strings.Repeat("1", 64), action))
		failure := request(t, h, "POST", "/api/v1/operations", fakeToken, "application/json", job, 501)
		if !strings.Contains(failure.Body.String(), "device_unavailable") {
			t.Fatal("wrong failure")
		}
		request(t, h, "POST", "/api/v1/operations", fakeToken, "application/json", append(job, job...), 400)
	}
	request(t, h, "POST", "/api/v1/operations", fakeToken, "application/json", []byte("{}"), 400)
}

func fakeIPA(t *testing.T) []byte {
	return ipaWithFolders(t)
}

func ipaWithFolders(t *testing.T, folders ...string) []byte {
	t.Helper()
	var b bytes.Buffer
	z := zip.NewWriter(&b)
	f, err := z.Create("Payload/ServerTest.app/Info.plist")
	if err != nil {
		t.Fatal(err)
	}
	_, err = fmt.Fprint(f, `<?xml version="1.0" encoding="UTF-8"?>
    <plist version="1.0"><dict>
    <key>CFBundleName</key><string>ServerTest</string>
    <key>CFBundleIdentifier</key><string>org.sidelight.test</string>
    <key>CFBundleShortVersionString</key><string>1.3</string>
    <key>CFBundleVersion</key><string>31</string>
    <key>CFBundleExecutable</key><string>ServerTest</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    </dict></plist>`)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = z.Create("Payload/ServerTest.app/ServerTest"); err != nil {
		t.Fatal(err)
	}
	for _, folder := range folders {
		if _, err = z.Create("Payload/ServerTest.app/" + folder + "/Info.plist"); err != nil {
			t.Fatal(err)
		}
	}
	if err = z.Close(); err != nil {
		t.Fatal(err)
	}
	return b.Bytes()
}

func TestLibraryLifecycle(t *testing.T) {
	dir := t.TempDir()
	body := fakeIPA(t)
	h := testAPI(t, dir, int64(len(body)))
	const path = "/api/v1/apps"
	const raw = "application/octet-stream"
	empty := func() {
		l := request(t, h, "GET", path, fakeToken, "", nil, 200)
		if strings.TrimSpace(l.Body.String()) != "{\"apps\":[]}" {
			t.Fatal("expected empty library")
		}
	}
	empty()
	request(t, h, "POST", path, fakeToken, "text/plain", body, 415)
	request(t, h, "POST", path, fakeToken, raw, []byte("invalid"), 422)
	request(t, h, "POST", path, fakeToken, raw, append(body, 0), 413)
	empty()
	created := request(t, h, "POST", path, fakeToken, raw, body, 201)
	id := fmt.Sprintf("%x", sha256.Sum256(body))
	uri := path + "/" + id
	if created.Header().Get("Location") != uri {
		t.Fatal("wrong resource URL")
	}
	request(t, h, "POST", path, fakeToken, raw, body, 409)
	h = testAPI(t, dir, int64(len(body)))
	item := request(t, h, "GET", uri, fakeToken, "", nil, 200)
	var meta map[string]any
	if err := json.Unmarshal(item.Body.Bytes(), &meta); err != nil {
		t.Fatal(err)
	}
	if meta["bundleId"] != "org.sidelight.test" || meta["id"] != id || meta["sizeBytes"] != float64(len(body)) {
		t.Fatal("metadata mismatch")
	}
	archive := request(t, h, "GET", uri+"/ipa", fakeToken, "", nil, 200)
	if !bytes.Equal(archive.Body.Bytes(), body) {
		t.Fatal("archive changed")
	}
	request(t, h, "DELETE", uri, fakeToken, "", nil, 204)
	request(t, h, "GET", uri, fakeToken, "", nil, 404)
	request(t, h, "GET", uri+"/ipa", fakeToken, "", nil, 404)
	request(t, h, "DELETE", uri, fakeToken, "", nil, 404)
	empty()
}

func TestOnlyOneServerCanOpenTheVolume(t *testing.T) {
	dir := t.TempDir()
	first, err := lockVolume(dir)
	if err != nil {
		t.Fatal(err)
	}
	if other, err := lockVolume(dir); err == nil {
		other.Close()
		t.Fatal("overlapping API servers")
	}
	first.Close()
	next, err := lockVolume(dir)
	if err != nil {
		t.Fatal(err)
	}
	next.Close()
}

func TestInterruptedUpload(t *testing.T) {
	h := testAPI(t, t.TempDir(), 1024)
	req := httptest.NewRequest("POST", "/api/v1/apps", iotest.ErrReader(io.ErrUnexpectedEOF))
	req.Header.Set("Content-Type", "application/octet-stream")
	req.Header.Set("Authorization", "Bearer "+fakeToken)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	if w.Code != 400 || !strings.Contains(w.Body.String(), "interrupted_upload") {
		t.Fatal("missing upload error")
	}
}

func TestDefaultsRecoverAfterStorageReturns(t *testing.T) {
	dir := t.TempDir()
	body := fakeIPA(t)
	h := testAPI(t, dir, int64(len(body)))
	created := request(t, h, "POST", "/api/v1/apps", fakeToken, "application/octet-stream", body, 201)
	app := created.Header().Get("Location")
	const link = "/api/v1/bundles/org.sidelight.test/ipa"
	request(t, h, "PUT", app+"/default", fakeToken, "", nil, 204)

	// Make both replacing the defaults and confirming their state fail.
	file := filepath.Join(dir, "library", "defaults.json")
	if err := os.Rename(file, file+".saved"); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(file, 0700); err != nil {
		t.Fatal(err)
	}
	request(t, h, "DELETE", app+"/default", fakeToken, "", nil, 500)
	for _, path := range []string{"/healthz", "/api/v1/apps", app, link} {
		request(t, h, "GET", path, fakeToken, "", nil, 503)
	}
	request(t, h, "DELETE", app, fakeToken, "", nil, 503)
	if err := os.Remove(file); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(file+".saved", file); err != nil {
		t.Fatal(err)
	}
	time.Sleep(1100 * time.Millisecond) // Retry-After is one second.
	request(t, h, "GET", "/api/v1/apps", fakeToken, "", nil, 200)
	request(t, h, "GET", "/healthz", fakeToken, "", nil, 200)
	request(t, h, "DELETE", app, fakeToken, "", nil, 409)
	if got := request(t, h, "GET", link, fakeToken, "", nil, 200); !bytes.Equal(body, got.Body.Bytes()) {
		t.Fatal("default lost after storage recovered")
	}
}

func TestArchiveHeadUsesMetadataOnly(t *testing.T) {
	dir := t.TempDir()
	body := fakeIPA(t)
	h := testAPI(t, dir, int64(len(body)))
	created := request(t, h, "POST", "/api/v1/apps", fakeToken, "application/octet-stream", body, 201)
	app := created.Header().Get("Location")
	id := filepath.Base(app)
	request(t, h, "PUT", app+"/default", fakeToken, "", nil, 204)
	file := filepath.Join(dir, "library", "apps", id, "app.ipa")
	if err := os.Rename(file, file+".offline"); err != nil {
		t.Fatal(err)
	}
	for _, url := range []string{app + "/ipa", "/api/v1/bundles/org.sidelight.test/ipa"} {
		w := request(t, h, "HEAD", url, fakeToken, "", nil, 200)
		if w.Body.Len() != 0 || w.Header().Get("Content-Length") != fmt.Sprint(len(body)) ||
			w.Header().Get("ETag") != fmt.Sprintf("%q", id) {
			t.Fatal("incorrect HEAD metadata")
		}
	}
}

func TestBrowserAuthenticationAndOrigin(t *testing.T) {
	h := testAPI(t, t.TempDir(), 1024)
	for _, tc := range []struct {
		user, password, client, origin string
		want                           int
	}{
		{"other", fakeToken, "web", "", 401},
		{"sidelight", "wrong", "web", "", 401},
		{"sidelight", fakeToken, "", "", 403},
		{"sidelight", fakeToken, "web", "https://other.example", 403},
		{"sidelight", fakeToken, "web", "https://test.example", 201},
	} {
		r := httptest.NewRequest("POST", "https://test.example/api/v1/apps", bytes.NewReader(fakeIPA(t)))
		r.SetBasicAuth(tc.user, tc.password)
		r.Header.Set("X-Sidelight-Client", tc.client)
		r.Header.Set("Origin", tc.origin)
		r.Header.Set("Content-Type", "application/octet-stream")
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		if w.Code != tc.want {
			t.Fatalf("expected %d, got %d", tc.want, w.Code)
		}
	}
}

func TestSettledListDoesNotConfirmAnInFlightChange(t *testing.T) {
	store, err := catalog.Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	a := &api{catalog: store}
	if err := a.loadDefaults(); err != nil {
		t.Fatal(err)
	}
	list := authenticate(fakeToken, http.HandlerFunc(a.list))
	finish := a.beginChange()
	request(t, list, "GET", "/api/v1/apps", fakeToken, "", nil, 200)
	w := request(t, list, "GET", "/api/v1/apps?settled=1", fakeToken, "", nil, 503)
	if w.Header().Get("Retry-After") != "1" || !strings.Contains(w.Body.String(), "busy") {
		t.Fatal("expected a retryable busy response")
	}
	finish()
	request(t, list, "GET", "/api/v1/apps?settled=1", fakeToken, "", nil, 200)
}
