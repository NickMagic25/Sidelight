package catalog

import (
	"errors"
	"io"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

const strayWriter = writersDir + "/ABCDEFGHIJKLMNOPQRSTUVWXYZ"

func closeStore(t testing.TB, s *Store) {
	t.Helper()
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
}

func wantRefused(t testing.TB, f *fakeS3, dir, reason string) {
	t.Helper()
	s, err := OpenS3(dir, f.options())
	if err == nil {
		s.Close()
		t.Fatal("opened the prefix")
	}
	if !strings.Contains(err.Error(), reason) || strings.Contains(err.Error(), serverText) {
		t.Fatalf("got %q, want it to mention %q", err, reason)
	}
}

func TestASecondWriterIsRefused(t *testing.T) {
	f := newFakeS3(t)
	first := f.open(t.TempDir())
	app := add(t, first, ipa(t, "1.0"))
	marker := f.writers()
	// What the first writer has under way must be left alone.
	other := strings.Repeat("ab", 32)
	f.set(markerKey(other), []byte{})
	f.set(archiveKey(other), []byte("half sent"))
	before := f.keys()

	second := t.TempDir()
	for range 2 {
		wantRefused(t, f, second, marker[0])
		wantWriters(t, f, marker...)
		wantKeys(t, f, before...)
	}
	add(t, first, ipa(t, "2.0"))

	closeStore(t, first)
	wantWriters(t, f)
	s := f.open(second)
	if _, err := s.Get(app.ID); err != nil {
		t.Fatal(err)
	}
	if got := f.writers(); len(got) != 1 || got[0] == marker[0] {
		t.Fatalf("the writers are %v after %v", got, marker)
	}
}

func TestACrashedWriterReturnsWithItsOwnFolder(t *testing.T) {
	f := newFakeS3(t)
	dir := t.TempDir()
	app := add(t, f.open(dir), ipa(t, "1.0"))
	marker := f.writers() // There was no Close.

	// A blank disk can't tell the crash from an API that is still running.
	blank := t.TempDir()
	wantRefused(t, f, blank, marker[0])
	wantWriters(t, f, marker...)

	s := f.open(dir)
	wantIDs(t, s, app.ID)
	wantWriters(t, f, marker...)
	closeStore(t, s)
	wantIDs(t, f.open(blank), app.ID)
}

func TestABlankDiskAfterTheOwnerRemovesTheMarker(t *testing.T) {
	f := newFakeS3(t)
	app := add(t, f.open(t.TempDir()), ipa(t, "1.0"))
	for _, marker := range f.writers() {
		f.set(marker, nil)
	}
	wantIDs(t, f.open(t.TempDir()), app.ID)
}

func TestUnknownMarkersAreKept(t *testing.T) {
	for name, reason := range map[string]string{
		strayWriter:                    strayWriter,
		writersDir + "/evil\ntext":     "something unknown",
		writersDir + "/a/b":            "something unknown",
		writersDir + "/" + "lowercase": "something unknown",
	} {
		f := newFakeS3(t)
		f.set(name, []byte("x"))
		wantRefused(t, f, t.TempDir(), reason)
		wantWriters(t, f, name)
	}
}

func TestWritersStartingTogether(t *testing.T) {
	for range 20 {
		f := newFakeS3(t)
		var mu sync.Mutex
		var opened []*Store
		var wg sync.WaitGroup
		for range 4 {
			dir := t.TempDir()
			wg.Go(func() {
				if s, err := OpenS3(dir, f.options()); err == nil {
					mu.Lock()
					opened = append(opened, s)
					mu.Unlock()
				}
			})
		}
		wg.Wait()
		if len(opened) > 1 || len(f.writers()) != len(opened) {
			t.Fatalf("%d opened, leaving %v", len(opened), f.writers())
		}
	}
}

func TestStartingNeedsConfirmation(t *testing.T) {
	isMarker := func(key string) bool { return strings.HasPrefix(key, writersDir+"/") }
	for name, c := range map[string]struct {
		fail   func(method, key string) int
		reason string
		left   int
	}{
		"marker refused":        {func(m, k string) int { return when(m == http.MethodPut && isMarker(k), 403) }, "403", 0},
		"reply to marker lost":  {func(m, k string) int { return when(m == http.MethodPut && isMarker(k), -403) }, "403", 0},
		"list refused":          {func(m, k string) int { return when(k == "", 403) }, "403", 0},
		"list and undo refused": {func(m, k string) int { return when(k == "" || m == http.MethodDelete, 403) }, "removing this API's marker", 1},
	} {
		t.Run(name, func(t *testing.T) {
			f := newFakeS3(t)
			dir := t.TempDir()
			f.setFail(c.fail)
			wantRefused(t, f, dir, c.reason)
			if got := f.writers(); len(got) != c.left {
				t.Fatalf("the writers are %v, want %d", got, c.left)
			}
			f.setFail(nil)
			closeStore(t, f.open(dir))
			wantWriters(t, f)
		})
	}
	t.Run("marker not listed", func(t *testing.T) {
		f := newFakeS3(t)
		f.hideWriters = true
		wantRefused(t, f, t.TempDir(), "can't be ruled out")
		wantWriters(t, f)
	})
}

func when(condition bool, status int) int {
	if condition {
		return status
	}
	return 0
}

func TestTheWriterIDIsOnDiskBeforeItsMarkerIsSent(t *testing.T) {
	f := newFakeS3(t)
	dir := t.TempDir()
	name := filepath.Join(dir, stagingDir, writerIDFile)
	f.setFail(func(method, key string) int {
		if data, err := os.ReadFile(name); method == http.MethodPut && (err != nil || path.Base(key) != string(data)) {
			t.Errorf("sent %s with %q on disk (%v)", key, data, err)
		}
		return 0
	})
	closeStore(t, f.open(dir))
	f.setFail(nil)

	mustWrite(t, name, "../apps")
	wantRefused(t, f, dir, "damaged")
	wantWriters(t, f)
}

func TestCloseCanBeRepeated(t *testing.T) {
	f := newFakeS3(t)
	s := f.open(t.TempDir())
	app := add(t, s, ipa(t, "1.0"))
	f.set(strayWriter, []byte{})
	f.setFail(func(method, _ string) int { return when(method == http.MethodDelete, 403) })
	if err := s.Close(); err == nil || strings.Contains(err.Error(), serverText) {
		t.Fatalf("got %v", err)
	}
	f.setFail(nil)
	// Another writer may already have taken over.
	if err := s.Delete(app.ID); !errors.Is(err, errClosed) {
		t.Fatalf("got %v, want errClosed", err)
	}
	for range 2 {
		closeStore(t, s)
		wantWriters(t, f, strayWriter)
	}
}

func TestCloseRefusesWhileInUse(t *testing.T) {
	f := newFakeS3(t)
	for name, s := range map[string]*Store{"disk": open(t, t.TempDir()), "s3": f.open(t.TempDir())} {
		t.Run(name, func(t *testing.T) {
			writers := f.writers()
			body, send := io.Pipe()
			added := make(chan error, 1)
			go func() {
				_, err := s.Add(body, testLimit)
				added <- err
			}()
			data := ipa(t, "1.0")
			send.Write(data[:1]) // Returns once Add has read it.
			if err := s.Close(); err == nil {
				t.Fatal("closed during an upload")
			}
			wantWriters(t, f, writers...)
			send.Write(data[1:])
			send.Close()
			if err := <-added; err != nil {
				t.Fatal(err)
			}

			apps, _ := s.List()
			file, err := s.Archive(apps[0].ID)
			if err != nil {
				t.Fatal(err)
			}
			defer file.Close()
			closeStore(t, s)
			if _, err := file.Stat(); err != nil {
				t.Fatalf("an open file was closed: %v", err)
			}

			_, addErr := s.Add(strings.NewReader(""), testLimit)
			_, archiveErr := s.Archive(apps[0].ID)
			_, loadErr := s.LoadDefaults()
			for _, err := range []error{addErr, archiveErr, loadErr, s.SaveDefaults(nil), s.Delete(apps[0].ID)} {
				if !errors.Is(err, errClosed) {
					t.Errorf("got %v, want errClosed", err)
				}
			}
		})
	}
}
