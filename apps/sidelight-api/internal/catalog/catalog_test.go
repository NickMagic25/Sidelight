package catalog

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"sync"
	"testing"
	"testing/iotest"
	"time"

	"github.com/micromdm/plist"
)

const testLimit = 1 << 20

// Every archive here is made up on the spot.

type entry struct {
	name string
	data []byte
}

func zipOf(t testing.TB, entries ...entry) []byte {
	t.Helper()
	var out bytes.Buffer
	w := zip.NewWriter(&out)
	for _, e := range entries {
		f, err := w.Create(e.name)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := f.Write(e.data); err != nil {
			t.Fatal(err)
		}
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	return out.Bytes()
}

func xmlPlist(pairs ...string) []byte {
	var out strings.Builder
	out.WriteString(`<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>`)
	for i := 0; i < len(pairs); i += 2 {
		fmt.Fprintf(&out, "<key>%s</key><string>%s</string>", pairs[i], pairs[i+1])
	}
	out.WriteString("</dict></plist>")
	return []byte(out.String())
}

func ipaWith(t testing.TB, manifest []byte) []byte {
	return zipOf(t,
		entry{"Payload/", nil},
		entry{"Payload/Example.app/", nil},
		entry{"Payload/Example.app/Info.plist", manifest},
		entry{"Payload/Example.app/PlugIns/Side.appex/Info.plist", xmlPlist("CFBundleIdentifier", "org.example.app.side")},
	)
}

func ipa(t testing.TB, version string) []byte {
	return ipaWith(t, xmlPlist(
		"CFBundleIdentifier", "org.example.app",
		"CFBundleDisplayName", "Example",
		"CFBundleName", "Ex",
		"CFBundleShortVersionString", version,
		"CFBundleVersion", "15",
	))
}

func open(t testing.TB, dir string) *Store {
	t.Helper()
	s, err := Open(dir)
	if err != nil {
		t.Fatal(err)
	}
	return s
}

func add(t testing.TB, s *Store, data []byte) App {
	t.Helper()
	app, err := s.Add(bytes.NewReader(data), testLimit)
	if err != nil {
		t.Fatal(err)
	}
	return app
}

func wantIDs(t testing.TB, s *Store, ids ...string) {
	t.Helper()
	apps, err := s.List()
	if err != nil {
		t.Fatal(err)
	}
	got := make([]string, len(apps))
	for i, app := range apps {
		got[i] = app.ID
	}
	if fmt.Sprint(got) != fmt.Sprint(ids) {
		t.Fatalf("listed %v, want %v", got, ids)
	}
}

// wantClean checks that the folder holds exactly count archives and no leftovers.
func wantClean(t testing.TB, dir string, count int) {
	t.Helper()
	for sub, want := range map[string]int{incomingDir: 0, appsDir: count} {
		entries, err := os.ReadDir(filepath.Join(dir, libraryDir, sub))
		if err != nil {
			t.Fatal(err)
		}
		if len(entries) != want {
			t.Fatalf("%s holds %d entries, want %d", sub, len(entries), want)
		}
	}
}

func TestAddonFolders(t *testing.T) {
	dir := t.TempDir()
	s := open(t, dir)
	const root = "Payload/Example.app/"
	data := zipOf(t,
		entry{root + "Info.plist", xmlPlist("CFBundleIdentifier", "org.example", "CFBundleVersion", "1")},
		entry{root + "Watch/Sport.app/PlugIns/Inner.appex/Info.plist", nil},
		entry{root + "Watch/Sport.app/Info.plist", nil},
		entry{root + "AppClips/Clip.app/Info.plist", nil},
		entry{root + "PlugIns/🌎.appex/Program", nil},
		entry{root + "PlugIns/🌎.appex/Info.plist", nil},
		entry{root + "Other/PlugIns/Hidden.appex/Info.plist", nil},
		entry{root + "PlugIns/Other.app/Info.plist", nil},
	)
	want := []string{"AppClips/Clip.app", "Watch/Sport.app", "🌎.appex"}
	app := add(t, s, data)
	if !slices.Equal(app.Addons, want) {
		t.Fatal(app.Addons)
	}
	app.Addons[0] = "Changed.appex"
	list, err := s.List()
	if err != nil || !slices.Equal(list[0].Addons, want) {
		t.Fatal("caller modified saved record", err)
	}
	list[0].Addons[1] = "Other.appex"
	check := func() {
		got, err := s.Get(app.ID)
		if err != nil || !slices.Equal(got.Addons, want) {
			t.Fatal(got, err)
		}
	}
	check()
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
	s = open(t, dir)
	defer s.Close()
	check()
}

func TestAddonSetLimits(t *testing.T) {
	for _, name := range []string{".appex", "a/b.appex", "Watch/.app", "AppClips/a.appex", "a\\b.appex", "a\nb.appex", strings.Repeat("x", 250) + ".appex"} {
		if ValidAddons([]string{name}) {
			t.Errorf("accepted %q", name)
		}
	}
	var names []string
	var files []*zip.File
	for i := range 65 {
		name := fmt.Sprintf("Widget%02d.appex", i)
		names = append(names, name)
		files = append(files, &zip.File{FileHeader: zip.FileHeader{Name: "Payload/Test.app/PlugIns/" + name + "/Info.plist"}})
	}
	if !ValidAddons(names[:64]) || ValidAddons(names) || addonFolders(files, "Test") != nil {
		t.Fatal("a list must fit in full or be omitted")
	}
	for i := range names[:64] {
		names[i] = strings.Repeat("x", 115) + names[i]
	}
	if !ValidAddons(names[:63]) || ValidAddons(names[:64]) {
		t.Fatal("wrong total byte limit")
	}
}

func TestAddonFolderEncoding(t *testing.T) {
	const folder = "Café.appex"
	file := &zip.File{FileHeader: zip.FileHeader{Name: "Payload/Test.app/PlugIns/" + folder + "/Info.plist"}}
	if addonFolders([]*zip.File{file}, "Test") != nil {
		t.Fatal("unflagged non-ASCII folder was offered for removal")
	}
	file.Flags = 0x800
	if !slices.Equal(addonFolders([]*zip.File{file}, "Test"), []string{folder}) {
		t.Fatal("missing UTF-8 folder")
	}
	// A newly inspected app with no extensions can be a safe update.
	// Records from before add-on discovery must remain distinguishable.
	found := addonFolders(nil, "Test")
	data, err := json.Marshal(App{Addons: found})
	if err != nil || !bytes.Contains(data, []byte(`"addons":[]`)) {
		t.Fatal("empty folder list lost", err)
	}
}

func TestStoresAndDescribesAnUpload(t *testing.T) {
	s := open(t, t.TempDir())
	data := ipa(t, "1.2")
	before := time.Now().Truncate(time.Second)
	app := add(t, s, data)

	sum := sha256.Sum256(data)
	want := App{
		ID: hex.EncodeToString(sum[:]), Name: "Example", BundleID: "org.example.app",
		Version: "1.2", Build: "15", SizeBytes: int64(len(data)), UploadedAt: app.UploadedAt,
		Addons: []string{"Side.appex"},
	}
	if !reflect.DeepEqual(app, want) {
		t.Fatalf("got %+v, want %+v", app, want)
	}
	if app.UploadedAt.Before(before) || app.UploadedAt.Location() != time.UTC || app.UploadedAt.Nanosecond() != 0 {
		t.Fatalf("unexpected upload time %v", app.UploadedAt)
	}
	if got, err := s.Get(app.ID); err != nil || !reflect.DeepEqual(got, app) {
		t.Fatalf("Get returned %+v, %v", got, err)
	}
	file, err := s.Archive(app.ID)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	if got, err := io.ReadAll(file); err != nil || !bytes.Equal(got, data) {
		t.Fatalf("the download differs from the upload (%v)", err)
	}
}

func TestJSONMatchesTheInterface(t *testing.T) {
	app := App{ID: "ab", Name: "Example", BundleID: "org.example.app", Version: "1.2", Build: "15",
		SizeBytes: 123, UploadedAt: time.Date(2026, 12, 25, 1, 2, 3, 0, time.UTC)}
	got, err := json.Marshal(app)
	want := `{"id":"ab","name":"Example","bundleId":"org.example.app","version":"1.2","build":"15","sizeBytes":123,"uploadedAt":"2026-12-25T01:02:03Z"}`
	if err != nil || string(got) != want {
		t.Fatalf("got %s, %v", got, err)
	}
	apps, err := open(t, t.TempDir()).List()
	if err != nil {
		t.Fatal(err)
	}
	if got, _ := json.Marshal(apps); string(got) != "[]" {
		t.Fatalf("an empty library is %s, want []", got)
	}
}

func TestReadsABinaryManifest(t *testing.T) {
	// {"CFBundleIdentifier": "org.example.bin", "CFBundleName": "Bin",
	//  "CFBundleVersion": "7"}
	objects := [][]byte{{0xD3, 1, 3, 5, 2, 4, 6}}
	for _, text := range []string{
		"CFBundleIdentifier", "org.example.bin", "CFBundleName", "Bin", "CFBundleVersion", "7",
	} {
		object := []byte{0x50 | byte(len(text))}
		if len(text) >= 15 {
			object = []byte{0x5F, 0x10, byte(len(text))}
		}
		objects = append(objects, append(object, text...))
	}
	app := add(t, open(t, t.TempDir()), ipaWith(t, binaryPlist(objects...)))
	// With no short version, the build is the version.
	if app.BundleID != "org.example.bin" || app.Name != "Bin" || app.Version != "7" || app.Build != "7" {
		t.Fatalf("got %+v", app)
	}
}

// binaryPlist lays objects out as a binary property list with one-byte
// references, the first object being the root.
func binaryPlist(objects ...[]byte) []byte {
	out := []byte("bplist00")
	var offsets []byte
	for _, object := range objects {
		offsets = append(offsets, byte(len(out)))
		out = append(out, object...)
	}
	table := len(out)
	out = append(out, offsets...)
	out = append(out, 0, 0, 0, 0, 0, 0, 1, 1)
	out = binary.BigEndian.AppendUint64(out, uint64(len(objects)))
	out = binary.BigEndian.AppendUint64(out, 0)
	return binary.BigEndian.AppendUint64(out, uint64(table))
}

func TestFallsBackToTheFolderName(t *testing.T) {
	app := add(t, open(t, t.TempDir()), ipaWith(t, xmlPlist(
		"CFBundleIdentifier", "org.example.app", "CFBundleDisplayName", " ", "CFBundleShortVersionString", "2.0")))
	if app.Name != "Example" || app.Version != "2.0" || app.Build != "" {
		t.Fatalf("got %+v", app)
	}
}

func TestRefusesInvalidArchives(t *testing.T) {
	good := ipa(t, "1.2")
	manifest := xmlPlist("CFBundleIdentifier", "org.example.app", "CFBundleVersion", "1")
	const main = "Payload/A.app/Info.plist"

	link := func() []byte {
		var out bytes.Buffer
		w := zip.NewWriter(&out)
		header := &zip.FileHeader{Name: main}
		header.SetMode(fs.ModeSymlink | 0o777)
		f, _ := w.CreateHeader(header)
		f.Write(manifest)
		w.Close()
		return out.Bytes()
	}()
	// Stored, so that a changed byte is caught by the checksum alone.
	corrupt := func() []byte {
		var out bytes.Buffer
		w := zip.NewWriter(&out)
		f, _ := w.CreateHeader(&zip.FileHeader{Name: main, Method: zip.Store})
		f.Write(manifest)
		w.Close()
		return bytes.Replace(out.Bytes(), []byte("org.example"), []byte("org.exbmple"), 1)
	}()
	// Its directory says the manifest lies far past the end of the file.
	misplaced := bytes.Clone(zipOf(t, entry{main, manifest}))
	at := bytes.LastIndex(misplaced, []byte("PK\x01\x02"))
	binary.LittleEndian.PutUint32(misplaced[at+42:], math.MaxUint32-1)

	hugeLength := binaryPlist(
		[]byte{0xD1, 1, 2},
		[]byte("\x5CCFBundleName"),
		append([]byte{0x5F, 0x13, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xF8}, "padding padding"...),
	)

	cases := map[string][]byte{
		"empty":               nil,
		"not a zip":           []byte("hello"),
		"cut short":           good[:len(good)-10],
		"cut to half":         good[:len(good)/2],
		"no files":            zipOf(t),
		"no app":              zipOf(t, entry{"Payload/readme.txt", nil}),
		"app elsewhere":       zipOf(t, entry{"Other/A.app/Info.plist", manifest}),
		"nested manifest":     zipOf(t, entry{"Payload/A.app/Sub/Info.plist", manifest}),
		"two apps":            zipOf(t, entry{main, manifest}, entry{"Payload/B.app/Info.plist", manifest}),
		"two manifests":       zipOf(t, entry{main, manifest}, entry{main, manifest}),
		"aliased manifest":    zipOf(t, entry{main, manifest}, entry{"Payload/A.app/./Info.plist", manifest}),
		"escaping path":       zipOf(t, entry{main, manifest}, entry{"../../evil", nil}),
		"absolute path":       zipOf(t, entry{main, manifest}, entry{"/etc/evil", nil}),
		"linked manifest":     link,
		"corrupt manifest":    corrupt,
		"misplaced manifest":  misplaced,
		"manifest not plist":  ipaWith(t, []byte("nope")),
		"binary junk":         ipaWith(t, []byte("bplist00junk")),
		"impossible length":   ipaWith(t, hugeLength),
		"self-reference":      ipaWith(t, binaryPlist([]byte{0xA1, 0})),
		"deep nesting":        ipaWith(t, []byte("<plist>"+strings.Repeat("<array>", 100_000))),
		"oversized manifest":  ipaWith(t, make([]byte, maxManifestBytes+1)),
		"manifest is a list":  ipaWith(t, []byte("<plist><array/></plist>")),
		"wrong type":          ipaWith(t, []byte("<plist><dict><key>CFBundleIdentifier</key><integer>1</integer></dict></plist>")),
		"no bundle ID":        ipaWith(t, xmlPlist("CFBundleVersion", "1")),
		"bundle ID is a path": ipaWith(t, xmlPlist("CFBundleIdentifier", "../x", "CFBundleVersion", "1")),
		"no version":          ipaWith(t, xmlPlist("CFBundleIdentifier", "org.example.app")),
		"control characters":  ipaWith(t, xmlPlist("CFBundleIdentifier", "a.b", "CFBundleVersion", "1", "CFBundleName", "a&#10;b")),
		"endless name":        ipaWith(t, xmlPlist("CFBundleIdentifier", "a.b", "CFBundleVersion", "1", "CFBundleName", strings.Repeat("x", 256))),
	}
	dir := t.TempDir()
	s := open(t, dir)
	for name, data := range cases {
		t.Run(name, func(t *testing.T) {
			if _, err := s.Add(bytes.NewReader(data), testLimit); !errors.Is(err, ErrInvalid) {
				t.Fatalf("got %v, want ErrInvalid", err)
			}
		})
	}
	wantIDs(t, s)
	wantClean(t, dir, 0)
}

func TestBoundsTheTableOfContents(t *testing.T) {
	// Checked directly: an archive that really passes the limit is 32 MiB.
	data := ipa(t, "1.2")
	in := &boundedReaderAt{r: bytes.NewReader(data), left: 200}
	if _, err := describe(in, int64(len(data))); !errors.Is(err, ErrInvalid) || in.err != nil {
		t.Fatalf("got %v and %v", err, in.err)
	}
}

type failingReaderAt struct{}

func (failingReaderAt) ReadAt([]byte, int64) (int, error) { return 0, fs.ErrPermission }

func TestStorageFailureIsNotTheArchivesFault(t *testing.T) {
	// Nor is an archive's nonsense position a storage failure.
	in := &boundedReaderAt{r: failingReaderAt{}, left: 100}
	if _, err := in.ReadAt(make([]byte, 1), -1); err == nil || in.err != nil {
		t.Fatalf("got %v and %v", err, in.err)
	}

	_, err := inspect(failingReaderAt{}, 1000)
	if !errors.Is(err, fs.ErrPermission) || errors.Is(err, ErrInvalid) {
		t.Fatalf("got %v", err)
	}
}

func TestHoldsUploadsToTheLimit(t *testing.T) {
	dir := t.TempDir()
	s := open(t, dir)
	data := ipa(t, "1.2")
	size := int64(len(data))
	for _, limit := range []int64{size - 1, 1, 0, -1} {
		if _, err := s.Add(bytes.NewReader(data), limit); !errors.Is(err, ErrTooLarge) {
			t.Fatalf("limit %d: got %v, want ErrTooLarge", limit, err)
		}
	}
	// It stops at the limit instead of reading an endless body.
	if _, err := s.Add(endless{}, 1000); !errors.Is(err, ErrTooLarge) {
		t.Fatalf("got %v, want ErrTooLarge", err)
	}
	wantClean(t, dir, 0)
	if _, err := s.Add(bytes.NewReader(data), size); err != nil {
		t.Fatalf("an upload of exactly the limit: %v", err)
	}
	if _, err := s.Add(bytes.NewReader(ipa(t, "1.3")), math.MaxInt64); err != nil {
		t.Fatalf("the largest limit there is: %v", err)
	}
}

type endless struct{}

func (endless) Read(p []byte) (int, error) { return len(p), nil }

func TestAnInterruptedUploadLeavesNothing(t *testing.T) {
	dir := t.TempDir()
	s := open(t, dir)
	broken := errors.New("connection lost")
	body := io.MultiReader(bytes.NewReader(ipa(t, "1.2")), iotest.ErrReader(broken))
	_, err := s.Add(body, testLimit)
	if !errors.Is(err, broken) || errors.Is(err, ErrInvalid) {
		t.Fatalf("got %v, want the reader's own error", err)
	}
	wantIDs(t, s)
	wantClean(t, dir, 0)
}

func TestRefusesTheSameArchiveTwice(t *testing.T) {
	dir := t.TempDir()
	s := open(t, dir)
	app := add(t, s, ipa(t, "1.2"))
	if _, err := s.Add(bytes.NewReader(ipa(t, "1.2")), testLimit); !errors.Is(err, ErrDuplicate) {
		t.Fatalf("got %v, want ErrDuplicate", err)
	}
	if got, err := s.Get(app.ID); err != nil || !reflect.DeepEqual(got, app) {
		t.Fatalf("the first upload changed: %+v, %v", got, err)
	}
	wantClean(t, dir, 1)
}

func TestVersionsAreSeparateAndSurviveReopening(t *testing.T) {
	dir := t.TempDir()
	s := open(t, dir)
	first, second, third := add(t, s, ipa(t, "1.0")), add(t, s, ipa(t, "2.0")), add(t, s, ipa(t, "3.0"))
	wantIDs(t, s, third.ID, second.ID, first.ID)

	if err := s.Delete(second.ID); err != nil {
		t.Fatal(err)
	}
	if err := s.Delete(second.ID); !errors.Is(err, ErrNotFound) {
		t.Fatalf("deleting again: got %v, want ErrNotFound", err)
	}

	s = open(t, dir)
	wantIDs(t, s, third.ID, first.ID)
	wantClean(t, dir, 2)
	if got, err := s.Get(first.ID); err != nil || !reflect.DeepEqual(got, first) {
		t.Fatalf("got %+v, %v, want %+v", got, err, first)
	}
	if again := add(t, s, ipa(t, "2.0")); again.ID != second.ID {
		t.Fatalf("a deleted archive came back as %s, want %s", again.ID, second.ID)
	}
}

func TestUnknownIDsNeverReachTheFilesystem(t *testing.T) {
	dir := t.TempDir()
	s := open(t, dir)
	app := add(t, s, ipa(t, "1.2"))
	for _, id := range []string{
		"", ".", "..", "../incoming", "../../secret", "/etc/passwd", app.ID + "/", app.ID + "/app.json",
		strings.ToUpper(app.ID), strings.Repeat("0", 64),
	} {
		if _, err := s.Get(id); !errors.Is(err, ErrNotFound) {
			t.Errorf("Get(%q): %v", id, err)
		}
		if _, err := s.Archive(id); !errors.Is(err, ErrNotFound) {
			t.Errorf("Archive(%q): %v", id, err)
		}
		if err := s.Delete(id); !errors.Is(err, ErrNotFound) {
			t.Errorf("Delete(%q): %v", id, err)
		}
	}
	wantClean(t, dir, 1)
}

func TestOpenClearsWhatACrashLeft(t *testing.T) {
	dir := t.TempDir()
	app := add(t, open(t, dir), ipa(t, "1.2"))
	library := filepath.Join(dir, libraryDir)
	leftover := filepath.Join(library, incomingDir, "LEFTOVER")
	if err := os.Mkdir(leftover, 0o700); err != nil {
		t.Fatal(err)
	}
	mustWrite(t, filepath.Join(leftover, archiveFile), "half an upl")
	mustWrite(t, filepath.Join(library, appsDir, ".DS_Store"), "")
	mustWrite(t, filepath.Join(dir, "token"), "someone else's file")

	wantIDs(t, open(t, dir), app.ID)
	if _, err := os.Stat(leftover); !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("the leftover is still there (%v)", err)
	}
	if _, err := os.Stat(filepath.Join(dir, "token")); err != nil {
		t.Fatalf("a file outside the library was touched: %v", err)
	}
}

func mustWrite(t testing.TB, name, data string) {
	t.Helper()
	if err := os.WriteFile(name, []byte(data), 0o600); err != nil {
		t.Fatal(err)
	}
}

func TestOpenReportsDamage(t *testing.T) {
	damage := map[string]func(t *testing.T, app string){
		"archive cut short": func(t *testing.T, app string) { mustWrite(t, filepath.Join(app, archiveFile), "PK") },
		"record torn":       func(t *testing.T, app string) { mustWrite(t, filepath.Join(app, recordFile), `{"app":{"id"`) },
		"record of another": func(t *testing.T, app string) { mustWrite(t, filepath.Join(app, recordFile), `{"app":{"id":"x"}}`) },
		"archive missing": func(t *testing.T, app string) {
			if err := os.Remove(filepath.Join(app, archiveFile)); err != nil {
				t.Fatal(err)
			}
		},
	}
	for name, harm := range damage {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			app := add(t, open(t, dir), ipa(t, "1.2"))
			harm(t, filepath.Join(dir, libraryDir, appsDir, app.ID))
			if _, err := Open(dir); err == nil || !strings.Contains(err.Error(), app.ID) {
				t.Fatalf("got %v, want an error naming the archive", err)
			}
		})
	}
}

func TestStaysInsideItsFolder(t *testing.T) {
	dir, outside := t.TempDir(), t.TempDir()
	if err := os.Symlink(outside, filepath.Join(dir, libraryDir)); err != nil {
		t.Fatal(err)
	}
	if _, err := Open(dir); err == nil {
		t.Fatal("opened a library that leads outside its folder")
	}
	if entries, _ := os.ReadDir(outside); len(entries) != 0 {
		t.Fatalf("wrote %d entries outside its folder", len(entries))
	}
}

func TestFilesArePrivate(t *testing.T) {
	dir := t.TempDir()
	add(t, open(t, dir), ipa(t, "1.2"))
	err := filepath.WalkDir(filepath.Join(dir, libraryDir), func(name string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		info, err := d.Info()
		if err == nil && info.Mode().Perm()&0o077 != 0 {
			t.Errorf("%s has mode %v", name, info.Mode())
		}
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
}

func TestConcurrentUse(t *testing.T) {
	dir := t.TempDir()
	s := open(t, dir)
	const versions, copies = 8, 4
	var uploads [versions][]byte
	for v := range uploads {
		uploads[v] = ipa(t, fmt.Sprintf("1.%d", v))
	}

	var mu sync.Mutex
	added := 0
	var wg sync.WaitGroup
	for _, data := range uploads {
		for range copies {
			wg.Go(func() {
				// OneByteReader keeps the uploads overlapping.
				_, err := s.Add(iotest.OneByteReader(bytes.NewReader(data)), testLimit)
				if err == nil {
					mu.Lock()
					added++
					mu.Unlock()
				} else if !errors.Is(err, ErrDuplicate) {
					t.Errorf("Add: %v", err)
				}
			})
		}
		wg.Go(func() {
			apps, _ := s.List()
			for _, app := range apps {
				file, err := s.Archive(app.ID)
				if err != nil {
					t.Errorf("Archive: %v", err)
					continue
				}
				file.Close()
			}
		})
	}
	wg.Wait()
	if added != versions {
		t.Fatalf("%d uploads succeeded, want one for each of %d archives", added, versions)
	}
	wantClean(t, dir, versions)

	apps, _ := s.List()
	for _, app := range apps {
		file, err := s.Archive(app.ID)
		if err != nil {
			t.Fatal(err)
		}
		defer file.Close()
		for range 2 {
			wg.Go(func() {
				if err := s.Delete(app.ID); err != nil && !errors.Is(err, ErrNotFound) {
					t.Errorf("Delete: %v", err)
				}
			})
		}
		wg.Go(func() {
			// A download already under way carries on.
			if n, err := io.Copy(io.Discard, file); err != nil || n != app.SizeBytes {
				t.Errorf("read %d of %d bytes: %v", n, app.SizeBytes, err)
			}
		})
	}
	wg.Wait()
	wantIDs(t, s)
	wantClean(t, dir, 0)
}

// The plist package must refuse, not crash on, whatever it is given.
func FuzzInspect(f *testing.F) {
	f.Add([]byte("bplist00"))
	f.Add(xmlPlist("CFBundleIdentifier", "org.example.app", "CFBundleVersion", "1"))
	f.Add(binaryPlist([]byte{0xD1, 1, 2}, []byte("\x5CCFBundleName"), []byte("\x51A")))
	f.Fuzz(func(t *testing.T, manifest []byte) {
		var info infoPlist
		if plist.Unmarshal(manifest, &info) == nil {
			info.app("Example")
		}
		inspect(bytes.NewReader(manifest), int64(len(manifest)))
	})
}
