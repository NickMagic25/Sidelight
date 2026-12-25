package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"sidelight-api/internal/catalog"
	"sidelight-api/internal/jobs"
)

func must(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func TestServerManagedLifetime(t *testing.T) {
	root, spool := t.TempDir(), t.TempDir()
	must(t, os.Chmod(spool, 0700))
	store, err := catalog.Open(root)
	must(t, err)
	defer store.Close()
	var m *manager
	var h http.Handler
	restart := func() {
		if m != nil {
			m.close()
		}
		m, err = openManager(root, spool)
		must(t, err)
		h, err = routesWithManager(store, fakeToken, 1<<20, m)
		must(t, err)
	}
	restart()
	defer func() { m.close() }()
	if duplicate, err := openManager(t.TempDir(), spool); err == nil {
		duplicate.close()
		t.Fatal("two API writers")
	}
	const ops = "/api/v1/operations"
	const managed = "/api/v1/installations/"
	const raw = "application/octet-stream"
	const kind = "application/json"
	device := jobs.Device{ID: "target", Name: "iPad", Ready: true}
	pulse := func() {
		must(t, jobs.Write(filepath.Join(spool, jobs.Heartbeat), jobs.Pulse{Device: device, CheckedAt: time.Now()}))
	}
	upload := func(b []byte) string {
		var a catalog.App
		must(t, json.Unmarshal(request(t, h, "POST", "/api/v1/apps", fakeToken, raw, b, 201).Body.Bytes(), &a))
		return a.ID
	}
	first := ipaWithFolders(t, "PlugIns/Share.appex", "PlugIns/Keep.appex", "Watch/Game.app")
	second := ipaWithFolders(t, "PlugIns/Keep.appex", "PlugIns/New.appex")
	id, other := upload(first), upload(second)
	send := func(action, id string, status int) {
		b, _ := json.Marshal(map[string]any{"deviceId": device.ID, "action": action, "appId": id})
		w := request(t, h, "POST", ops, fakeToken, kind, b, status)
		if status == 202 {
			get := request(t, h, "GET", w.Header().Get("Location"), fakeToken, "", nil, 200)
			if !bytes.Equal(w.Body.Bytes(), get.Body.Bytes()) {
				t.Fatal("receipt not retrievable")
			}
		}
	}
	send("install", id, 409)
	pulse()
	send("update", id, 409)
	options := func(action, options string, status int) {
		t.Helper()
		body := fmt.Sprintf(`{"deviceId":"target","action":"%s","appId":"%s","options":%s}`, action, id, options)
		request(t, h, "POST", ops, fakeToken, kind, []byte(body), status)
	}
	for _, bad := range []string{
		`{"stripAddons":true,"removedAddons":["Share.appex"]}`,
		`{"removedAddons":["Share.appex","Share.appex"]}`,
		`{"removedAddons":["Missing.appex"]}`,
		`{"removedAddons":["Watch/../Share.appex"]}`,
		`{"removedAddons":["share.appex"]}`,
	} {
		options("install", bad, 400)
	}
	options("update", `{"singleProfile":true}`, 400)
	options("install", `{"removedAddons":["Watch/Game.app","Share.appex"],"singleProfile":true}`, 202)
	send("install", id, 409)
	restart()
	request(t, h, "DELETE", "/api/v1/apps/"+id, fakeToken, "", nil, 409)
	now := time.Now().UTC()
	ready, running := filepath.Join(spool, jobs.Ready), filepath.Join(spool, jobs.Running)
	step := func() { pulse(); must(t, m.step(t.Context(), now)) }
	const signed = "org.sidelight.test.ABCDE12345"
	complete := func(action, code string, want []byte) {
		t.Helper()
		step()
		var req jobs.Request
		must(t, jobs.Read(filepath.Join(ready, "request.json"), &req))
		if req.Options == nil || !req.Options.SingleProfile || req.Options.StripAddons ||
			!slices.Equal(req.Options.RemovedAddons, []string{"Share.appex", "Watch/Game.app"}) {
			t.Fatalf("lost add-on choices during %s: %+v", action, req.Options)
		}
		folders := []string{"Keep.appex", "New.appex"}
		if req.AppID == id {
			folders = []string{"Keep.appex", "Share.appex", "Watch/Game.app"}
		}
		if !slices.Equal(req.ExpectedAddons, folders) {
			t.Fatalf("wrong add-ons for %s: %v", action, req.ExpectedAddons)
		}
		if req.Action != action || req.Automatic != m.Operations[0].Automatic || (action != "install" && req.InstalledBundleID != signed) {
			t.Fatal(req)
		}
		data, err := os.ReadFile(filepath.Join(ready, "app.ipa"))
		must(t, err)
		if !bytes.Equal(data, want) {
			t.Fatal("wrong IPA")
		}
		must(t, os.Rename(ready, running))
		restart()
		step()
		if !m.active() {
			t.Fatal("lost active operation across restart")
		}
		expiredTrash := filepath.Join(spool, "retired")
		must(t, os.MkdirAll(expiredTrash, 0700))
		must(t, os.WriteFile(filepath.Join(expiredTrash, "old.ipa"), []byte("interrupted cleanup"), 0600))
		r := jobs.Result{Status: "succeeded", Code: code, InstalledBundleID: signed, ExpiresAt: now.Add(7 * 24 * time.Hour)}
		must(t, jobs.Write(filepath.Join(running, "receipt.json"), jobs.Receipt{ID: req.ID, Result: r}))
		step()
		if m.Operations[0].Status != "succeeded" || len(m.Installations) != 1 {
			t.Fatal(m.ledger)
		}
	}
	complete("install", "installed", first)
	unknown := upload(ipaWithFolders(t, "PlugIns/"+strings.Repeat("A", 251)+".appex"))
	send("update", unknown, 202)
	step()
	if m.Operations[0].Status != "needs_attention" || m.Operations[0].Code != "addons_unconfirmed" ||
		m.Installations[0].Next == nil || m.Installations[0].AppID != id {
		t.Fatal("an update with unreadable add-ons must stop without affecting renewal", m.ledger)
	}
	if _, err := os.Stat(ready); !os.IsNotExist(err) {
		t.Fatal("unverified add-on list sent to worker")
	}
	send("install", other, 409)
	send("refresh", other, 409)
	send("update", other, 202)
	request(t, h, "DELETE", managed+id, fakeToken, "", nil, 409)
	complete("update", "updated", second)
	restart()
	if m.Installations[0].AppID != other {
		t.Fatal("wrong installed version")
	}
	request(t, h, "DELETE", "/api/v1/apps/"+other, fakeToken, "", nil, 409)
	toggle := func(value bool) {
		request(t, h, "PUT", managed+other, fakeToken, kind, []byte(fmt.Sprintf("{\"autoRefresh\":%t}", value)), 200)
	}
	toggle(false)
	step()
	if m.Installations[0].Next != nil {
		t.Fatal("automatic refresh still enabled")
	}
	toggle(true)
	send("refresh", other, 202)
	now = now.Add(time.Minute)
	complete("refresh", "refreshed", second)
	// A new default for downloads never silently changes a renewal.
	request(t, h, "PUT", "/api/v1/apps/"+id+"/default", fakeToken, "", nil, 204)
	restart()
	now = *m.Installations[0].Next
	device.ID = "replacement"
	step()
	if m.active() {
		t.Fatal("renewal followed a different pairing")
	}
	device.ID = "target"
	complete("refresh", "refreshed", second)
	if !m.Operations[0].Automatic {
		t.Fatal("missing automatic renewal")
	}
	now = *m.Installations[0].Next
	step()
	must(t, os.RemoveAll(ready)) // simulate a missing dispatch after interruption
	restart()
	step()
	if m.Operations[0].Status != "uncertain" || m.Installations[0].Next != nil {
		t.Fatal("unproved write was retried")
	}
	now = now.Add(24 * time.Hour)
	step()
	if m.active() {
		t.Fatal("replayed uncertain write")
	}
	request(t, h, "DELETE", managed+other, fakeToken, "", nil, 204)
	request(t, h, "DELETE", "/api/v1/apps/"+other, fakeToken, "", nil, 204)
}

func TestRefreshFailurePolicy(t *testing.T) {
	now := time.Now().UTC()
	for _, test := range []struct {
		status, code string
		retry        bool
	}{
		{"retry", "device_unreachable", true}, {"needs_attention", "sign_in_required", false},
		{"uncertain", "install_unconfirmed", false}, {"succeeded", "refreshed", true}, {"needs_attention", "worker_unavailable", true}, {"needs_attention", "target_changed", true}, {"retry", "sensitive message", false},
	} {
		l := ledger{Installations: []installation{{AppID: "a", BundleID: "b", DeviceID: "d", SignedID: "app.team", ExpiresAt: now.Add(time.Hour), AutoRefresh: true}}}
		l.enqueue("refresh", "d", "a", "b", true, true, now)
		l.finish(jobs.Result{Status: test.status, Code: test.code, InstalledBundleID: "app.team", ExpiresAt: now.Add(time.Hour)}, now)
		if (l.Installations[0].Next != nil) != test.retry || l.Operations[0].Status == "succeeded" || strings.Contains(l.Operations[0].Code, "sensitive") {
			t.Fatal(l)
		}
	}
}

func TestEnrollmentRelayOnlyDuringConsent(t *testing.T) {
	store, err := catalog.Open(t.TempDir())
	must(t, err)
	defer store.Close()
	dir, err := os.MkdirTemp("", "sl-")
	must(t, err)
	defer os.RemoveAll(dir)
	m := &manager{spool: dir}
	h, err := routesWithManager(store, fakeToken, maxIPA, m)
	must(t, err)
	host := httptest.NewServer(h)
	defer host.Close()
	url := host.URL + "/api/v1/enrollment"
	open := func(basic bool, status int) io.ReadCloser {
		req, err := http.NewRequest("POST", url, nil)
		must(t, err)
		req.Header.Set("Upgrade", enrollmentProtocol)
		req.Header.Set("Connection", "Upgrade")
		if basic {
			req.SetBasicAuth("sidelight", fakeToken)
			req.Header.Set("X-Sidelight-Client", "web")
		} else {
			req.Header.Set("Authorization", "Bearer "+fakeToken)
		}
		response, err := host.Client().Do(req)
		must(t, err)
		if response.StatusCode != status {
			t.Fatalf("got %d expected %d", response.StatusCode, status)
		}
		return response.Body
	}
	open(false, 409).Close()
	l, err := net.Listen("unix", filepath.Join(dir, "enroll.sock"))
	must(t, err)
	defer l.Close()
	open(true, 403).Close()
	for i := 0; i < 3; i++ {
		b := open(false, 101)
		defer b.Close()
		c, err := l.Accept()
		must(t, err)
		defer c.Close()
		must(t, c.SetDeadline(time.Now().Add(time.Second*5)))
		_, err = io.WriteString(b.(io.Writer), "to receiver\n")
		must(t, err)
		line, err := bufio.NewReader(c).ReadString('\n')
		must(t, err)
		if line != "to receiver\n" {
			t.Fatal("unexpected desktop data")
		}
		_, err = io.WriteString(c, "to desktop\n")
		must(t, err)
		line, err = bufio.NewReader(b).ReadString('\n')
		must(t, err)
		if line != "to desktop\n" {
			t.Fatal("unexpected receiver data")
		}
	}
	open(false, 409).Close()
}
func TestExpiredAppCanReconnect(t *testing.T) {
	now := time.Now().UTC()
	l := ledger{Installations: []installation{{AppID: "a", BundleID: "b", DeviceID: "d", SignedID: "app.team", ExpiresAt: now.Add(-time.Hour), AutoRefresh: true}}}
	l.enqueue("refresh", "d", "a", "b", true, true, now)
	l.finish(jobs.Result{Status: "retry", Code: "device_unreachable"}, now)
	if next := l.Installations[0].Next; next == nil || !next.Equal(now.Add(6*time.Hour)) {
		t.Fatal("disconnected iPad lost scheduled refresh after expiry")
	}
}
