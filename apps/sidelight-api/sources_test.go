package main

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"sidelight-api/internal/catalog"
	"sidelight-api/internal/jobs"
)

// All source tests use an in-memory transport. Never contact a name from a
// fixture or the real GitHub API, even if an unexpected URL is constructed.
type sourceRoundTrip func(*http.Request) (*http.Response, error)

func (f sourceRoundTrip) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

type sourceFixture struct {
	*api
	h        http.Handler
	t        *testing.T
	url      string
	files    map[string][]byte
	requests int
}

const sourcesPath = "/api/v1/sources"
const testBundle = "org.sidelight.test"
const testAsset = "https://downloads.example/demo.ipa?secret=private"
const testFeed = "https://downloads.example/index.json"

func newSourceFixture(t *testing.T) *sourceFixture {
	t.Helper()
	root, spool := t.TempDir(), t.TempDir()
	must(t, os.Chmod(spool, 0700))
	store, err := catalog.Open(root)
	must(t, err)
	t.Cleanup(func() { must(t, store.Close()) })
	m, err := openManager(root, spool)
	must(t, err)
	t.Cleanup(m.close)
	h, err := routesWithManager(store, fakeToken, 1<<20, m)
	must(t, err)
	f := &sourceFixture{api: m.api, h: h, t: t, url: testFeed, files: map[string][]byte{}}
	f.sources.client.Transport = sourceRoundTrip(func(r *http.Request) (*http.Response, error) {
		f.requests++
		if r.Method != "GET" || r.Header.Get("Authorization") != "" || r.Header.Get("Cookie") != "" || r.Header.Get("Referer") != "" {
			t.Fatal("unexpected credentials or method")
		}
		file, ok := f.files[r.URL.String()]
		if !ok {
			t.Fatalf("unexpected request to %s", r.URL.Hostname())
		}
		return &http.Response{StatusCode: 200, Body: io.NopCloser(bytes.NewReader(file)), ContentLength: int64(len(file)), Request: r}, nil
	})
	return f
}

func (f *sourceFixture) post(status int, data string) []byte {
	f.t.Helper()
	w := request(f.t, f.h, "POST", sourcesPath, fakeToken, "application/json", []byte(data), status)
	if strings.Contains(w.Body.String(), "private") || strings.Contains(w.Body.String(), "generation") {
		f.t.Fatal("returned a private link or binding")
	}
	return w.Body.Bytes()
}

func sourceIPA(t *testing.T, bundle, version string) []byte {
	t.Helper()
	var body bytes.Buffer
	z := zip.NewWriter(&body)
	p, err := z.Create("Payload/Demo.app/Info.plist")
	must(t, err)
	_, err = fmt.Fprintf(p, `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
<key>CFBundleName</key><string>Demo</string>
<key>CFBundleIdentifier</key><string>%s</string>
<key>CFBundleShortVersionString</key><string>%s</string>
<key>CFBundleVersion</key><string>1</string>
</dict></plist>`, bundle, version)
	must(t, err)
	must(t, z.Close())
	return body.Bytes()
}

func (f *sourceFixture) publish(version string, digest bool) string {
	body := sourceIPA(f.t, testBundle, version)
	sum := fmt.Sprintf("%x", sha256.Sum256(body))
	field := ""
	if digest {
		field = `,"sha256":"` + sum + `"`
	}
	f.files[testFeed] = []byte(fmt.Sprintf(`{"apps":[{"name":"Demo","bundleIdentifier":%q,"versions":[{"version":%q,"downloadURL":%q%s}]}]}`, testBundle, version, testAsset, field))
	f.files[testAsset] = body
	return sum
}

func (f *sourceFixture) previewKey(kind string) string {
	f.t.Helper()
	var preview struct {
		Kind    string
		Choices []sourceChoice
	}
	must(f.t, json.Unmarshal(f.post(200, fmt.Sprintf(`{"action":"preview","url":%q}`, f.url)), &preview))
	if preview.Kind != kind || len(preview.Choices) != 1 || !validID(preview.Choices[0].Key) {
		f.t.Fatal(preview)
	}
	return preview.Choices[0].Key
}

func (f *sourceFixture) importBody(key string, follow bool) string {
	return fmt.Sprintf(`{"action":"import","url":%q,"key":%q,"follow":%t}`, f.url, key, follow)
}

func (f *sourceFixture) followDemo() sourceInfo {
	f.t.Helper()
	id := f.publish("1.2", true)
	key := f.previewKey("feed")
	var imported struct {
		Source    sourceInfo
		App       release
		Duplicate bool
	}
	must(f.t, json.Unmarshal(f.post(200, f.importBody(key, true)), &imported))
	if imported.App.ID != id || imported.Duplicate || imported.App.IsDefault || imported.Source.AppID != id || imported.Source.AutoUpdate {
		f.t.Fatal(imported)
	}
	var rows []subscription
	must(f.t, jobs.Read(f.sources.file, &rows))
	if len(rows) != 1 || rows[0].sourceInfo != imported.Source {
		f.t.Fatal("subscription not durable")
	}
	return imported.Source
}

func (f *sourceFixture) deviceReady(source sourceInfo) {
	f.t.Helper()
	d := jobs.Device{ID: "device", Ready: true}
	must(f.t, jobs.Write(filepath.Join(f.spool, jobs.Heartbeat), jobs.Pulse{Device: d, CheckedAt: time.Now()}))
	must(f.t, f.save(ledger{Installations: []installation{{BundleID: source.BundleID, SignedID: source.BundleID + ".ABCDE12345", DeviceID: d.ID, AppID: source.AppID, AutoRefresh: true, ExpiresAt: time.Now().Add(time.Hour)}}}))
}

func (f *sourceFixture) check(id string) sourceInfo {
	f.t.Helper()
	var result struct{ Source sourceInfo }
	must(f.t, json.Unmarshal(f.post(200, fmt.Sprintf(`{"action":"check","id":%q}`, id)), &result))
	return result.Source
}

func TestSourceNetworkPolicy(t *testing.T) {
	for _, url := range []string{"http://example.org/file.ipa", "https://example.org:80/file.ipa", "https://example.org:/", "https://user:pw@real.example/file.ipa", "https://127.0.0.1/file.ipa", "https://[::1]/", "https://example.org@metadata.google.internal/", "https://source.example/file.ipa?token=private", "https://source.example/file.ipa#secret", "https://localhost/", "https://api.default.svc.cluster.local/", "https://127.1/", "https://example.org\\@other.example/a"} {
		if sourceLink(url, true) != nil {
			t.Errorf("allowed %q", url)
		}
	}
	good := netip.MustParseAddr("8.8.8.8")
	if !publicSourceAddresses([]netip.Addr{good, netip.MustParseAddr("2606:4700:4700::1111")}) || publicSourceAddresses(nil) {
		t.Fatal("public address decision")
	}
	for _, raw := range []string{"0.0.0.1", "127.0.0.1", "10.0.1.1", "192.168.0.1", "172.31.255.255", "100.64.1.1", "169.254.169.254", "168.63.129.16", "192.0.2.1", "198.18.0.1", "192.0.0.1", "224.0.0.1", "240.0.0.1", "255.255.255.255", "::1", "::ffff:127.0.0.1", "64:ff9b::7f00:1", "2002:7f00:1::", "fe80::1", "fc00::1", "2001:db8::1", "2001::1", "3fff::1"} {
		if publicSourceAddresses([]netip.Addr{good, netip.MustParseAddr(raw)}) {
			t.Errorf("accepted split DNS answer containing %s", raw)
		}
	}
	s := newSourceStore("")
	for _, next := range []string{"https://downloads.example/file.ipa?signature=private", "http://host.example/file.ipa", "https://169.254.169.254/latest", "https://[::1]/", "https://user:private@downloads.example/", "https://host.example:444/"} {
		calls := 0
		s.client.Transport = sourceRoundTrip(func(r *http.Request) (*http.Response, error) {
			calls++
			res := &http.Response{StatusCode: 302, Request: r, Header: http.Header{"Location": []string{next}}, Body: http.NoBody}
			if calls == 2 {
				if r.Header.Get("Referer") != "" || r.URL.String() != next {
					t.Fatal("leaked referrer or changed redirect")
				}
				res.StatusCode = 200
			}
			return res, nil
		})
		res, err := s.fetch(t.Context(), testAsset)
		if res != nil {
			res.Body.Close()
		}
		if strings.HasSuffix(next, "signature=private") {
			if calls != 2 || err != nil {
				t.Fatal("rejected signed redirect", err)
			}
		} else if err != invalidLink || calls != 1 {
			t.Fatal("unsafe redirect", err)
		}
	}
}

func TestSourceFeeds(t *testing.T) {
	f := newSourceFixture(t)
	f.files[testFeed] = []byte(`{"apps":[
		{"name":"Release","bundleIdentifier":"demo","releaseChannels":[
			{"track":"beta","releases":[{"version":"9","downloadURL":"https://a.example/beta.ipa"}]},
			{"track":"stable","releases":[{"version":"1.2","platformURLs":[{"platform":"tvos","downloadURL":"https://a.example/tv.ipa"},{"platform":"ios","downloadURL":"https://a.example/phone.ipa"}]}]}
		]},
		{"name":"Legacy","bundleIdentifier":"older","version":"1.0","downloadURL":"https://a.example/old.ipa"},
		{"name":"Legacy","bundleIdentifier":"older","version":"1.00.1","downloadURL":"https://a.example/new.ipa"},
		{"name":"TV","bundleIdentifier":"tv","version":"3","platform":"tvos","downloadURL":"https://a.example/tv.ipa"},
		{"name":"Beta","bundleIdentifier":"beta","version":"3","isBeta":true,"downloadURL":"https://a.example/beta.ipa"}
	]}`)
	_, choices, err := f.sources.preview(t.Context(), testFeed, false)
	must(t, err)
	if len(choices) != 2 || choices[0].link != "https://a.example/phone.ipa" || choices[1].Version != "1.00.1" {
		t.Fatal(choices)
	}
	for _, pair := range [][2]string{{"1.20", "1.2"}, {"1.0001.3", "1.1.02"}, {"100000000000000000000000000000000000", "99"}} {
		if !higherVersion(pair[0], pair[1]) || higherVersion(pair[1], pair[0]) {
			t.Fatal(pair)
		}
	}
	for _, v := range []string{"1.0.00", "..2", "2.0-beta", "2.0.", "01", "١٢", "2rc1"} {
		if higherVersion(v, "1") {
			t.Fatal(v)
		}
	}
}

func TestSourceGitHubAndDirect(t *testing.T) {
	f := newSourceFixture(t)
	f.url = "https://github.com/test/repo/releases/latest"
	publish := func(version string) {
		body := sourceIPA(t, testBundle, version)
		f.files[testAsset] = body
		f.files["https://api.github.com/repos/test/repo/releases/latest"] = []byte(fmt.Sprintf(`{"tag_name":"v%s","assets":[{"name":"Demo-v%s.ipa","state":"uploaded","browser_download_url":%q,"digest":"sha256:%x"},{"name":"README.md","state":"uploaded","browser_download_url":"https://a.example/readme"}]}`, version, version, testAsset, sha256.Sum256(body)))
	}
	publish("1.0")
	key := f.previewKey("github")
	publish("1.1")
	f.post(409, f.importBody(key, true))
	var result struct{ Source sourceInfo }
	must(t, json.Unmarshal(f.post(200, f.importBody(f.previewKey("github"), true)), &result))
	publish("1.2")
	if next := f.check(result.Source.ID); next.Code != "imported" || next.Version != "1.2" {
		t.Fatal(next)
	}
	f.url = "https://files.example/Demo.ipa"
	f.files[f.url] = f.files[testAsset]
	key = f.previewKey("ipa")
	f.post(400, f.importBody(key, true))
	if !bytes.Contains(f.post(200, f.importBody(key, false)), []byte(`"duplicate":true`)) {
		t.Fatal("already stored release not recognized")
	}
}

func TestSourceGitHubPrereleaseConsent(t *testing.T) {
	const releases = "https://api.github.com/repos/demo/app/releases"
	f := newSourceFixture(t)
	f.url = "https://github.com/demo/app"
	for _, other := range []string{testFeed, "https://downloads.example/App.ipa", f.url + "/releases/download/v1/demo.ipa"} {
		f.post(400, fmt.Sprintf(`{"action":"preview","url":%q,"includePrereleases":true}`, other))
	}
	release := func(tag, version string, pre bool) string {
		body := sourceIPA(t, testBundle, version)
		f.files[testAsset] = body
		return fmt.Sprintf(`{"tag_name":"v%s","prerelease":%t,"assets":[{"name":"App-v%s.ipa","state":"uploaded","browser_download_url":%q,"digest":"sha256:%x"}]}`, tag, pre, tag, testAsset, sha256.Sum256(body))
	}
	setList := func(items ...string) {
		f.files[releases+"?per_page=100"] = []byte(`[{"draft":true},{"tag_name":"no-app","assets":[]},` + strings.Join(items, ",") + "]")
	}
	preview := func(pre bool) sourceChoice {
		var answer struct{ Choices []sourceChoice }
		must(t, json.Unmarshal(f.post(200, fmt.Sprintf(`{"action":"preview","url":%q,"includePrereleases":true}`, f.url)), &answer))
		if len(answer.Choices) != 1 || answer.Choices[0].Prerelease != pre {
			t.Fatal(answer)
		}
		return answer.Choices[0]
	}
	withTests := func(key string) string {
		return fmt.Sprintf(`{"action":"import","url":%q,"key":%q,"includePrereleases":true,"follow":true}`, f.url, key)
	}
	stable := release("1.0", "1.0", false)
	f.files[releases+"/latest"] = []byte(stable)
	setList(stable)
	stableKey := f.previewKey("github")
	if choice := preview(false); choice.Key == stableKey {
		t.Fatal("stable preview authorized prerelease subscription")
	}
	f.post(409, withTests(stableKey))
	beta := release("1.1-beta1", "1.1", true)
	setList(beta, stable)
	choice := preview(true)
	if choice.Version != "v1.1-beta1" {
		t.Fatal(choice)
	}
	f.post(409, f.importBody(choice.Key, true))
	var result struct{ Source sourceInfo }
	must(t, json.Unmarshal(f.post(200, withTests(choice.Key)), &result))
	source := result.Source
	if !source.IncludePrereleases || !source.Prerelease || source.AutoUpdate || source.Version != "1.1" {
		t.Fatal(source)
	}
	var listed struct{ Sources []sourceInfo }
	must(t, json.Unmarshal(request(t, f.h, "GET", sourcesPath, fakeToken, "", nil, 200).Body.Bytes(), &listed))
	if len(listed.Sources) != 1 || listed.Sources[0] != source {
		t.Fatal("setting lost on reload")
	}
	f.post(400, fmt.Sprintf(`{"action":"check","id":%q,"includePrereleases":false}`, source.ID))
	setList(release("1.2", "1.2", false), beta)
	current := f.check(source.ID)
	if current.Prerelease || !current.IncludePrereleases || current.Code != "imported" || current.Version != "1.2" || f.active() {
		t.Fatal(current)
	}
	f.deviceReady(current)
	f.post(200, fmt.Sprintf(`{"action":"autoUpdate","id":%q,"autoUpdate":true}`, source.ID))
	setList(release("1.3-rc1", "1.3", true))
	manual := f.check(source.ID)
	if !manual.Prerelease || manual.AutoUpdate || manual.Code != "version_mismatch" || f.active() {
		t.Fatal("non-numeric tag enabled a device change", manual)
	}
}

func TestSourceGitHubPrereleasePolicy(t *testing.T) {
	asset := `{"tag_name":"v1.0","prerelease":true,"assets":[{"name":"app.ipa","state":"uploaded","browser_download_url":"https://download.example/app.ipa"}]}`
	stable, err := githubChoices([]byte(asset), false)
	must(t, err)
	if len(stable) > 0 {
		t.Fatal("pre-release accepted without consent")
	}
	// Opting in never introduces a shortcut around the page size limit or
	// permits downloads from drafts.
	if _, err := githubChoices([]byte("["+strings.Repeat(asset+",", 100)+asset+"]"), true); err != sourceTooLarge {
		t.Fatal(err)
	}
	draft, err := githubChoices([]byte("["+strings.Replace(asset, "{", `{"draft":true,`, 1)+"]"), true)
	must(t, err)
	if len(draft) > 0 {
		t.Fatal("draft release offered")
	}
}

func TestSourceAuthenticationLimitsAndIntegrity(t *testing.T) {
	f := newSourceFixture(t)
	request(t, f.h, "POST", sourcesPath, "", "application/json", nil, 401)
	request(t, f.h, "GET", sourcesPath, "", "", nil, 401)
	request(t, f.h, "POST", sourcesPath, fakeToken, "text/plain", nil, 415)
	f.post(400, `{"action":"preview","url":"https://public.example","token":"secret"}`)
	f.post(400, `{"action":"preview","url":"https://public.example"}{}`)
	f.post(400, `{"action":"preview","url":"https://internal.invalid/?secret=private"}`)
	if f.requests != 0 {
		t.Fatal("network before authorization and validation")
	}
	f.publish("1.0", true)
	key := f.previewKey("feed")
	f.files[testAsset] = sourceIPA(t, testBundle, "1.1")
	f.post(422, f.importBody(key, false))
	f.publish("1.0", false)
	key = f.previewKey("feed")
	f.files[testAsset] = sourceIPA(t, "another.app", "1.0")
	f.post(422, f.importBody(key, false))
	f.files[testAsset] = sourceIPA(t, testBundle, "2.0")
	f.post(422, f.importBody(key, false))
	f.files[testAsset] = []byte("invalid")
	f.post(422, f.importBody(key, false))
	f.files[testAsset] = make([]byte, f.limit+1)
	f.post(413, f.importBody(key, false))
	apps, err := f.catalog.List()
	must(t, err)
	if len(apps) != 0 {
		t.Fatal("rejected archive published")
	}
	f.uploads <- struct{}{}
	f.uploads <- struct{}{}
	f.post(429, f.importBody(key, false))
	<-f.uploads
	<-f.uploads
	must(t, os.WriteFile(f.sources.file, []byte("bad"), 0600))
	request(t, f.h, "GET", sourcesPath, fakeToken, "", nil, 500)
}

func TestSourceCheckExclusion(t *testing.T) {
	f := newSourceFixture(t)
	source := f.followDemo()
	_, err := f.sources.begin(source.ID, false)
	must(t, err)
	for _, action := range []string{"remove", "check"} {
		f.post(429, fmt.Sprintf(`{"action":%q,"id":%q}`, action, source.ID))
	}
	f.post(429, fmt.Sprintf(`{"action":"autoUpdate","autoUpdate":true,"id":%q}`, source.ID))
	if rows, err := f.sources.list(); err != nil || len(rows) != 1 || rows[0] != source {
		t.Fatal("source changed under an active check", rows, err)
	}
}

func TestSourceRefusedSubscriptionKeepsLibraryUnchanged(t *testing.T) {
	f := newSourceFixture(t)
	f.publish("1.0", true)
	key := f.previewKey("feed")
	f.post(409, fmt.Sprintf(`{"action":"import","url":%q,"key":%q,"follow":true,"autoUpdate":true}`, f.url, key))
	if apps, err := f.catalog.List(); err != nil || len(apps) != 0 {
		t.Fatal("unexpected unconfirmed import", apps, err)
	}
	prior := f.followDemo()
	f.publish("2", true)
	f.post(409, f.importBody(f.previewKey("feed"), true))
	if apps, err := f.catalog.List(); err != nil || len(apps) != 1 || apps[0].ID != prior.AppID {
		t.Fatal("duplicate subscription changed library", apps, err)
	}
}

func TestSourceManagedUpgrade(t *testing.T) {
	f := newSourceFixture(t)
	source := f.followDemo()
	toggle := fmt.Sprintf(`{"action":"autoUpdate","id":%q,"autoUpdate":true}`, source.ID)
	f.post(409, toggle)
	f.deviceReady(source)
	f.post(200, toggle)
	f.publish("1.20", true)
	if _, err := f.runSourceCheck(t.Context(), source.ID, true); err != sourceBusy {
		t.Fatal("checked too early", err)
	}
	var rows []subscription
	must(t, jobs.Read(f.sources.file, &rows))
	rows[0].CheckedAt = time.Now().UTC().Add(-checkInterval)
	must(t, jobs.Write(f.sources.file, rows))
	next, err := f.runSourceCheck(t.Context(), source.ID, true)
	must(t, err)
	if next.Code != "update_queued" || !next.AutoUpdate || !f.active() || f.Operations[0].AppID != next.AppID || !f.Operations[0].Automatic || f.Operations[0].Action != "update" || !f.Operations[0].AutoRefresh {
		t.Fatal(next, f.ledger)
	}
	if f.check(source.ID).Code != "current" || len(f.Operations) != 1 {
		t.Fatal("replayed automatic update")
	}
	// The original archive and queued operation survive removal of the source.
	f.post(204, fmt.Sprintf(`{"action":"remove","id":%q}`, source.ID))
	for _, id := range []string{source.AppID, next.AppID} {
		_, err = f.catalog.Get(id)
		must(t, err)
	}
	if !f.active() {
		t.Fatal("cancelled active update")
	}
}

func TestSourceAutomaticUpdateGuards(t *testing.T) {
	for _, tc := range []struct{ scenario, code string }{
		{"unverified", "unverified_release"},
		{"removed_digest", "unverified_release"},
		{"digest", "digest_mismatch"},
		{"rollback", "version_conflict"},
		{"same", "version_conflict"},
		{"new_installation", "update_paused"},
		{"disabled", "imported"},
		{"changed_device", "update_paused"},
		{"collision", "version_conflict"},
		{"no_consent", "imported"},
	} {
		t.Run(tc.scenario, func(t *testing.T) {
			f := newSourceFixture(t)
			source := f.followDemo()
			f.deviceReady(source)
			toggle := func(enabled bool) {
				f.post(200, fmt.Sprintf(`{"action":"autoUpdate","id":%q,"autoUpdate":%t}`, source.ID, enabled))
			}
			if tc.scenario != "no_consent" {
				toggle(true)
			}
			f.publish("2", true)
			switch tc.scenario {
			case "unverified":
				f.publish("2", false)
			case "removed_digest":
				f.publish("1.2", false)
			case "digest":
				f.files[testAsset] = sourceIPA(t, testBundle, "3")
			case "rollback":
				f.publish("1.1", true)
			case "same":
				f.publish("1.2.0", true)
			case "new_installation":
				f.deviceReady(source)
			case "disabled":
				toggle(false)
			case "changed_device":
				must(t, jobs.Write(filepath.Join(f.spool, jobs.Heartbeat), jobs.Pulse{Device: jobs.Device{ID: "another", Ready: true}, CheckedAt: time.Now()}))
			case "collision":
				_, err := f.catalog.Add(bytes.NewReader(sourceIPA(t, testBundle, "2.00")), f.limit)
				must(t, err)
			}
			next := f.check(source.ID)
			if next.AutoUpdate || next.Code != tc.code || f.active() {
				t.Fatal(next, f.ledger)
			}
		})
	}
}
