package catalog

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"maps"
	"net/http"
	"net/http/httptest"
	"os"
	"path"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"testing/iotest"
	"time"
)

const (
	testAccessKey = "TESTACCESSKEY"
	testSecretKey = "test-secret-key"
	// serverText stands for what a real service might put in an error.
	serverText = "private-server-text"
)

// fakeS3 is as much of an S3 service as the library uses. It lists two objects
// to a page.
type fakeS3 struct {
	*httptest.Server
	t testing.TB

	mu      sync.Mutex
	objects map[string][]byte
	log     []string
	// fail, if set, returns the status to refuse a request with, or 0. A
	// negative status does what was asked and then refuses it.
	fail func(method, key string) int
	// hideWriters leaves the writers' markers out of lists.
	hideWriters bool
	// download, if set, answers requests for an IPA.
	download func(w http.ResponseWriter, r *http.Request, data []byte)
}

func newFakeS3(t testing.TB) *fakeS3 {
	f := &fakeS3{t: t, objects: make(map[string][]byte)}
	f.Server = httptest.NewServer(f)
	t.Cleanup(f.Close)
	return f
}

func (f *fakeS3) options() S3Options {
	return S3Options{
		Endpoint: f.URL, Region: "test-1", Bucket: "library", Prefix: "/private/store/",
		AccessKey: testAccessKey, SecretKey: testSecretKey,
	}
}

func (f *fakeS3) open(dir string) *Store {
	f.t.Helper()
	s, err := OpenS3(dir, f.options())
	if err != nil {
		f.t.Fatal(err)
	}
	return s
}

// reopen shuts s down and opens the library from an empty folder.
func (f *fakeS3) reopen(s *Store) *Store {
	f.t.Helper()
	if err := s.Close(); err != nil {
		f.t.Fatal(err)
	}
	return f.open(f.t.TempDir())
}

func (f *fakeS3) setFail(fail func(method, key string) int) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.fail = fail
}

// keys returns what is stored, without the prefix or the writers' markers.
func (f *fakeS3) keys() []string {
	return slices.DeleteFunc(f.allKeys(), func(key string) bool { return strings.HasPrefix(key, writersDir) })
}

// writers returns the writers' markers.
func (f *fakeS3) writers() []string {
	return slices.DeleteFunc(f.allKeys(), func(key string) bool { return !strings.HasPrefix(key, writersDir) })
}

func (f *fakeS3) allKeys() []string {
	f.mu.Lock()
	defer f.mu.Unlock()
	keys := []string{}
	for key := range f.objects {
		keys = append(keys, strings.TrimPrefix(key, "private/store/"))
	}
	slices.Sort(keys)
	return keys
}

func (f *fakeS3) set(key string, data []byte) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if data == nil {
		delete(f.objects, "private/store/"+key)
	} else {
		f.objects["private/store/"+key] = data
	}
}

func (f *fakeS3) get(key string) []byte {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.objects["private/store/"+key]
}

func refuse(w http.ResponseWriter, status int, code string) {
	w.WriteHeader(status)
	fmt.Fprintf(w, "<Error><Code>%s</Code><Message>%s</Message></Error>", code, serverText)
}

func (f *fakeS3) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	body, err := io.ReadAll(r.Body)
	if err != nil {
		return
	}
	key, inBucket := strings.CutPrefix(strings.TrimSuffix(r.URL.Path, "/")+"/", "/library/")
	key = strings.TrimSuffix(key, "/")
	sum := sha256.Sum256(body)
	if !inBucket || r.Header.Get("X-Amz-Content-Sha256") != hex.EncodeToString(sum[:]) ||
		!strings.Contains(r.Header.Get("Authorization"), "Credential="+testAccessKey+"/") ||
		!strings.Contains(r.Header.Get("Authorization"), "/test-1/s3/aws4_request") {
		f.t.Errorf("unexpected request %s %s with %v", r.Method, r.URL, r.Header)
		refuse(w, 403, "AccessDenied")
		return
	}

	f.mu.Lock()
	download, data := f.download, f.objects[key]
	f.mu.Unlock()
	if download != nil && r.Method == http.MethodGet && path.Base(key) == archiveFile {
		download(w, r, data) // Without the lock, as it may take its time.
		return
	}

	f.mu.Lock()
	defer f.mu.Unlock()
	name := strings.TrimPrefix(key, "private/store/")
	f.log = append(f.log, r.Method+" "+name)
	status := 0
	if f.fail != nil {
		status = f.fail(r.Method, name)
	}
	if status > 0 {
		refuse(w, status, "Refused")
		return
	}
	switch {
	case r.Method == http.MethodPut:
		f.objects[key] = body
	case r.Method == http.MethodDelete:
		delete(f.objects, key)
	case key == "":
		f.list(w, r)
		return
	default:
		data, ok := f.objects[key]
		if !ok {
			refuse(w, 404, "NoSuchKey")
			return
		}
		w.Header().Set("Content-Length", strconv.Itoa(len(data)))
		w.Write(data)
		return
	}
	if status < 0 {
		refuse(w, -status, "Refused")
	}
}

func (f *fakeS3) list(w http.ResponseWriter, r *http.Request) {
	type object struct {
		Key  string
		Size int
	}
	var page struct {
		XMLName               xml.Name `xml:"ListBucketResult"`
		IsTruncated           bool
		NextContinuationToken string `xml:",omitempty"`
		Contents              []object
	}
	query := r.URL.Query()
	for _, key := range slices.Sorted(maps.Keys(f.objects)) {
		if !strings.HasPrefix(key, query.Get("prefix")) || key <= query.Get("continuation-token") {
			continue
		}
		if f.hideWriters && strings.HasPrefix(key, "private/store/"+writersDir) {
			continue
		}
		if len(page.Contents) == 2 {
			page.IsTruncated = true
			page.NextContinuationToken = page.Contents[1].Key
			break
		}
		page.Contents = append(page.Contents, object{key, len(f.objects[key])})
	}
	xml.NewEncoder(w).Encode(page)
}

func wantKeys(t testing.TB, f *fakeS3, want ...string) {
	t.Helper()
	slices.Sort(want)
	if got := f.keys(); !slices.Equal(got, want) {
		t.Fatalf("the bucket holds %v, want %v", got, want)
	}
}

func wantWriters(t testing.TB, f *fakeS3, want ...string) {
	t.Helper()
	if got := f.writers(); !slices.Equal(got, want) {
		t.Fatalf("the writers are %v, want %v", got, want)
	}
}

func wantNoStaging(t testing.TB, dir string) {
	t.Helper()
	entries, err := os.ReadDir(filepath.Join(dir, stagingDir, incomingDir))
	if err != nil || len(entries) != 0 {
		t.Fatalf("%d files left in staging (%v)", len(entries), err)
	}
}

func readArchive(t testing.TB, s *Store, id string) []byte {
	t.Helper()
	file, err := s.Archive(id)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	data, err := io.ReadAll(file)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func TestS3RestoresOnAFreshDisk(t *testing.T) {
	// None of this may be used.
	t.Setenv("AWS_ACCESS_KEY_ID", "AMBIENT")
	t.Setenv("AWS_SECRET_ACCESS_KEY", "AMBIENT")
	t.Setenv("AWS_REGION", "ambient-1")
	t.Setenv("AWS_ENDPOINT_URL", "http://127.0.0.1:1")
	t.Setenv("HTTP_PROXY", "http://127.0.0.1:1")

	f := newFakeS3(t)
	f.objects["elsewhere/apps/x"] = []byte("another tenant")
	dir := t.TempDir()
	s := f.open(dir)
	var apps []App
	for _, version := range []string{"1.0", "2.0", "3.0", "4.0"} {
		apps = append(apps, add(t, s, ipa(t, version)))
	}
	if err := s.SaveDefaults(map[string]string{"org.example.app": apps[0].ID}); err != nil {
		t.Fatal(err)
	}
	if err := s.Delete(apps[2].ID); err != nil {
		t.Fatal(err)
	}
	wantNoStaging(t, dir)

	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
	fresh := t.TempDir()
	s = f.open(fresh)
	wantIDs(t, s, apps[3].ID, apps[1].ID, apps[0].ID)
	if got, err := s.Get(apps[0].ID); err != nil || !reflect.DeepEqual(got, apps[0]) {
		t.Fatalf("got %+v, %v, want %+v", got, err, apps[0])
	}
	if !bytes.Equal(readArchive(t, s, apps[0].ID), ipa(t, "1.0")) {
		t.Fatal("the download differs from the upload")
	}
	wantNoStaging(t, fresh)
	if got, err := s.LoadDefaults(); err != nil || got["org.example.app"] != apps[0].ID {
		t.Fatalf("got defaults %v, %v", got, err)
	}
	want := []string{"elsewhere/apps/x", defaultsFile}
	for _, i := range []int{0, 1, 3} {
		want = append(want, recordKey(apps[i].ID), archiveKey(apps[i].ID))
	}
	wantKeys(t, f, want...)
}

func TestS3FilesSupportRangesAndOutliveDeletion(t *testing.T) {
	f := newFakeS3(t)
	s := f.open(t.TempDir())
	data := ipa(t, "1.2")
	app := add(t, s, data)
	file, err := s.Archive(app.ID)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	again, err := s.Archive(app.ID)
	if err != nil {
		t.Fatal(err)
	}
	defer again.Close()
	if err := s.Delete(app.ID); err != nil {
		t.Fatal(err)
	}
	part := make([]byte, 10)
	if _, err := file.ReadAt(part, 20); err != nil || !bytes.Equal(part, data[20:30]) {
		t.Fatalf("got %q, %v", part, err)
	}
	a, _ := file.Stat()
	b, _ := again.Stat()
	if !a.ModTime().Equal(b.ModTime()) || a.Size() != app.SizeBytes {
		t.Fatalf("two copies differ: %v and %v", a.ModTime(), b.ModTime())
	}
	if _, err := s.Archive(app.ID); !errors.Is(err, ErrNotFound) {
		t.Fatalf("got %v, want ErrNotFound", err)
	}
	wantKeys(t, f)
}

// An abandoned download must stop at the service too, and not just return.
func TestS3AbandonedDownloads(t *testing.T) {
	for name, sent := range map[string]int{"before the reply": -1, "partway": 100} {
		t.Run(name, func(t *testing.T) {
			f := newFakeS3(t)
			dir := t.TempDir()
			s := f.open(dir)
			app := add(t, s, ipa(t, "1.2"))
			started, stopped := make(chan struct{}), make(chan struct{})
			f.mu.Lock()
			f.download = func(w http.ResponseWriter, r *http.Request, data []byte) {
				if sent >= 0 {
					w.Header().Set("Content-Length", strconv.Itoa(len(data)))
					w.Write(data[:sent])
					w.(http.Flusher).Flush()
				}
				close(started)
				<-r.Context().Done() // Until the client hangs up.
				close(stopped)
			}
			f.mu.Unlock()

			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			result := make(chan error, 1)
			go func() {
				file, err := s.ArchiveContext(ctx, app.ID)
				if file != nil {
					file.Close()
				}
				result <- err
			}()
			wait := func(what string, done <-chan struct{}) {
				t.Helper()
				select {
				case <-done:
				case err := <-result:
					t.Fatalf("%s: the download ended early: %v", what, err)
				case <-time.After(10 * time.Second):
					t.Fatalf("%s took too long", what)
				}
			}
			wait("starting", started)
			if sent > 0 {
				wantStaged(t, dir, int64(sent))
			}
			cancel()
			select {
			case err := <-result:
				if !errors.Is(err, context.Canceled) || errors.Is(err, ErrNotFound) {
					t.Fatalf("got %v, want context.Canceled", err)
				}
			case <-time.After(10 * time.Second):
				t.Fatal("the download went on after it was abandoned")
			}
			wait("hanging up", stopped)
			wantNoStaging(t, dir)

			f.mu.Lock()
			f.download = nil
			f.mu.Unlock()
			if !bytes.Equal(readArchive(t, s, app.ID), ipa(t, "1.2")) {
				t.Fatal("the next download differs from the upload")
			}
			closeStore(t, s) // Nothing still holds the library.
		})
	}
}

// wantStaged waits until a download has put size bytes on disk.
func wantStaged(t testing.TB, dir string, size int64) {
	t.Helper()
	incoming := filepath.Join(dir, stagingDir, incomingDir)
	for range 1000 {
		entries, err := os.ReadDir(incoming)
		if err != nil {
			t.Fatal(err)
		}
		if len(entries) == 1 {
			if info, err := entries[0].Info(); err == nil && info.Size() == size {
				return
			}
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatalf("no download reached %d bytes", size)
}

func TestAFileOutlivesItsContext(t *testing.T) {
	f := newFakeS3(t)
	for name, s := range map[string]*Store{"disk": open(t, t.TempDir()), "s3": f.open(t.TempDir())} {
		t.Run(name, func(t *testing.T) {
			data := ipa(t, "1.2")
			app := add(t, s, data)
			ctx, cancel := context.WithCancel(context.Background())
			file, err := s.ArchiveContext(ctx, app.ID)
			if err != nil {
				t.Fatal(err)
			}
			defer file.Close()
			cancel()
			if got, err := io.ReadAll(file); err != nil || !bytes.Equal(got, data) {
				t.Fatalf("the file broke with its context (%v)", err)
			}
		})
	}
}

func TestS3RefusesWhatTheDiskDoes(t *testing.T) {
	f := newFakeS3(t)
	dir := t.TempDir()
	s := f.open(dir)
	data := ipa(t, "1.2")
	add(t, s, data)
	stored := f.keys()
	broken := errors.New("connection lost")
	for want, body := range map[error]io.Reader{
		ErrDuplicate: bytes.NewReader(data),
		ErrInvalid:   strings.NewReader("nope"),
		ErrTooLarge:  endless{},
		broken:       iotest.ErrReader(broken),
	} {
		if _, err := s.Add(body, testLimit); !errors.Is(err, want) {
			t.Errorf("got %v, want %v", err, want)
		}
	}
	wantKeys(t, f, stored...)
	wantNoStaging(t, dir)
}

// Whichever request of an upload fails, and whether or not the service did what
// was asked first, nothing of it is listed afterwards, and it can be repeated.
func TestS3FailedUploads(t *testing.T) {
	for _, step := range []string{archiveFile, recordFile, incomingDir} {
		for _, status := range []int{403, -403} {
			for _, cleanupWorks := range []bool{true, false} {
				t.Run(fmt.Sprint(step, status, cleanupWorks), func(t *testing.T) {
					f := newFakeS3(t)
					s := f.open(t.TempDir())
					f.setFail(func(method, key string) int {
						if method == http.MethodPut && strings.Contains(key, step) ||
							method == http.MethodDelete && !cleanupWorks {
							return status
						}
						return 0
					})
					_, err := s.Add(bytes.NewReader(ipa(t, "1.2")), testLimit)
					if err == nil || strings.Contains(err.Error(), serverText) {
						t.Fatalf("got %v", err)
					}
					wantIDs(t, s)

					f.setFail(nil)
					if cleanupWorks && step != incomingDir {
						wantKeys(t, f)
					}
					s = f.reopen(s)
					wantIDs(t, s)
					wantKeys(t, f)
					app := add(t, s, ipa(t, "1.2"))
					wantIDs(t, f.reopen(s), app.ID)
				})
			}
		}
	}
}

func TestS3FailedDeletions(t *testing.T) {
	setup := func(t *testing.T, fail func(method, key string) int) (*fakeS3, *Store, App, error) {
		f := newFakeS3(t)
		s := f.open(t.TempDir())
		app := add(t, s, ipa(t, "1.2"))
		f.setFail(fail)
		err := s.Delete(app.ID)
		f.setFail(nil)
		if err == nil || strings.Contains(err.Error(), serverText) {
			t.Fatalf("got %v", err)
		}
		return f, s, app, err
	}
	t.Run("not begun", func(t *testing.T) {
		f, s, app, err := setup(t, func(method, key string) int {
			if method == http.MethodDelete && strings.HasSuffix(key, recordFile) {
				return 403
			}
			return 0
		})
		if errors.Is(err, ErrCleanup) {
			t.Fatalf("got %v for an archive that is still there", err)
		}
		wantIDs(t, s, app.ID)
		readArchive(t, s, app.ID)
		s = f.reopen(s)
		wantIDs(t, s, app.ID)
		wantKeys(t, f, recordKey(app.ID), archiveKey(app.ID))
		if err := s.Delete(app.ID); err != nil {
			t.Fatal(err)
		}
		wantKeys(t, f)
	})
	t.Run("not cleared up", func(t *testing.T) {
		f, s, app, err := setup(t, func(method, key string) int {
			if method == http.MethodDelete && strings.HasSuffix(key, archiveFile) {
				return 403
			}
			return 0
		})
		if !errors.Is(err, ErrCleanup) {
			t.Fatalf("got %v, want ErrCleanup", err)
		}
		wantIDs(t, s)
		wantKeys(t, f, archiveKey(app.ID), markerKey(app.ID))
		wantIDs(t, f.reopen(s))
		wantKeys(t, f)
	})
}

func TestS3ReportsDamage(t *testing.T) {
	cases := map[string]func(f *fakeS3, id string){
		"IPA missing":    func(f *fakeS3, id string) { f.set(archiveKey(id), nil) },
		"record missing": func(f *fakeS3, id string) { f.set(recordKey(id), nil) },
		"IPA cut short":  func(f *fakeS3, id string) { f.set(archiveKey(id), []byte("PK")) },
		"record torn":    func(f *fakeS3, id string) { f.set(recordKey(id), []byte(`{"app":`)) },
		"record of another": func(f *fakeS3, id string) {
			f.set(recordKey(id), bytes.Replace(f.get(recordKey(id)), []byte(id), []byte(strings.Repeat("0", 64)), 1))
		},
	}
	for name, harm := range cases {
		t.Run(name, func(t *testing.T) {
			f := newFakeS3(t)
			s := f.open(t.TempDir())
			app := add(t, s, ipa(t, "1.2"))
			if err := s.Close(); err != nil {
				t.Fatal(err)
			}
			harm(f, app.ID)
			before := f.keys()
			if _, err := OpenS3(t.TempDir(), f.options()); err == nil || !strings.Contains(err.Error(), app.ID) {
				t.Fatalf("got %v, want an error naming the archive", err)
			}
			wantKeys(t, f, before...)
			wantWriters(t, f)
		})
	}
	t.Run("bytes changed", func(t *testing.T) {
		f := newFakeS3(t)
		dir := t.TempDir()
		s := f.open(dir)
		app := add(t, s, ipa(t, "1.2"))
		changed := bytes.Clone(f.get(archiveKey(app.ID)))
		changed[len(changed)/2] ^= 1
		f.set(archiveKey(app.ID), changed)
		if file, err := s.Archive(app.ID); err == nil || file != nil || errors.Is(err, ErrNotFound) {
			t.Fatalf("got %v, %v", file, err)
		}
		wantNoStaging(t, dir)
	})
}

func TestS3WontOpenOnAnError(t *testing.T) {
	f := newFakeS3(t)
	s := f.open(t.TempDir())
	add(t, s, ipa(t, "1.2"))
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
	for name, fail := range map[string]func(method, key string) int{
		"listing": func(_, key string) int { return map[bool]int{true: 403}[key == ""] },
		"record":  func(_, key string) int { return map[bool]int{true: 403}[strings.HasSuffix(key, recordFile)] },
	} {
		f.setFail(fail)
		_, err := OpenS3(t.TempDir(), f.options())
		if err == nil || !strings.Contains(err.Error(), "403") {
			t.Fatalf("%s: got %v", name, err)
		}
		for _, private := range []string{serverText, testAccessKey, testSecretKey, f.URL} {
			if strings.Contains(err.Error(), private) {
				t.Fatalf("%s: %q shows %q", name, err, private)
			}
		}
		wantWriters(t, f)
	}
}

func TestS3RefusesAnIncompleteList(t *testing.T) {
	for _, token := range []string{"", "<NextContinuationToken>same</NextContinuationToken>"} {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			fmt.Fprintf(w, "<ListBucketResult><IsTruncated>true</IsTruncated>%s</ListBucketResult>", token)
		}))
		defer server.Close()
		opts := (&fakeS3{Server: server}).options()
		if _, err := OpenS3(t.TempDir(), opts); err == nil || !strings.Contains(err.Error(), "incomplete") {
			t.Fatalf("got %v", err)
		}
	}
}

func TestS3FollowsNoRedirect(t *testing.T) {
	reached := false
	other := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { reached = true }))
	defer other.Close()
	for _, status := range []int{301, 302, 307, 308} {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			http.Redirect(w, r, other.URL+r.URL.Path, status)
		}))
		defer server.Close()
		_, err := OpenS3(t.TempDir(), (&fakeS3{Server: server}).options())
		if err == nil || strings.Contains(err.Error(), other.URL) {
			t.Fatalf("status %d: got %v", status, err)
		}
	}
	if reached {
		t.Fatal("a request went to another host")
	}
}

func TestS3ChecksItsOptions(t *testing.T) {
	good := S3Options{Endpoint: "https://s3.example.org", Bucket: "library", AccessKey: "a", SecretKey: "hidden"}
	if _, err := newClient(good); err != nil {
		t.Fatal(err)
	}
	for name, change := range map[string]func(*S3Options){
		"no endpoint":       func(o *S3Options) { o.Endpoint = "" },
		"no scheme":         func(o *S3Options) { o.Endpoint = "s3.example.org" },
		"other scheme":      func(o *S3Options) { o.Endpoint = "ftp://s3.example.org" },
		"credentials in it": func(o *S3Options) { o.Endpoint = "https://u:hidden@s3.example.org" },
		"no bucket":         func(o *S3Options) { o.Bucket = "" },
		"an ARN":            func(o *S3Options) { o.Bucket = "arn:aws:s3:us-east-1:1:accesspoint/x" },
		"bucket is a path":  func(o *S3Options) { o.Bucket = "a/../b" },
		"prefix escapes":    func(o *S3Options) { o.Prefix = "a/../../b" },
		"no access key":     func(o *S3Options) { o.AccessKey = "" },
		"no secret key":     func(o *S3Options) { o.SecretKey = "" },
	} {
		opts := good
		change(&opts)
		if _, err := newClient(opts); err == nil || strings.Contains(err.Error(), "hidden") {
			t.Errorf("%s: got %v", name, err)
		}
	}
}

func TestS3ConcurrentUse(t *testing.T) {
	f := newFakeS3(t)
	dir := t.TempDir()
	s := f.open(dir)
	var wg sync.WaitGroup
	for v := range 6 {
		data := ipa(t, fmt.Sprintf("1.%d", v))
		sum := sha256.Sum256(data)
		id := hex.EncodeToString(sum[:])
		for range 3 {
			wg.Go(func() {
				if _, err := s.Add(bytes.NewReader(data), testLimit); err != nil && !errors.Is(err, ErrDuplicate) {
					t.Errorf("Add: %v", err)
				}
				if file, err := s.Archive(id); err == nil {
					file.Close()
				} else if !errors.Is(err, ErrNotFound) {
					t.Errorf("Archive: %v", err)
				}
				if err := s.Delete(id); err != nil && !errors.Is(err, ErrNotFound) {
					t.Errorf("Delete: %v", err)
				}
			})
		}
	}
	wg.Wait()
	wantIDs(t, s)
	wantKeys(t, f)
	wantNoStaging(t, dir)
}

func TestDefaults(t *testing.T) {
	f := newFakeS3(t)
	diskDir, s3Dir := t.TempDir(), t.TempDir()
	for name, c := range map[string]struct {
		open   func() *Store
		damage func(data string)
	}{
		"disk": {func() *Store { return open(t, diskDir) }, func(data string) {
			mustWrite(t, filepath.Join(diskDir, libraryDir, defaultsFile), data)
		}},
		"s3": {func() *Store { return f.open(s3Dir) }, func(data string) { f.set(defaultsFile, []byte(data)) }},
	} {
		t.Run(name, func(t *testing.T) {
			check := func(want map[string]string) {
				t.Helper()
				got, err := c.open().LoadDefaults()
				if err != nil || got == nil || !maps.Equal(got, want) {
					t.Fatalf("got %v, %v, want %v", got, err, want)
				}
			}
			save := func(defaults map[string]string) {
				t.Helper()
				if err := c.open().SaveDefaults(defaults); err != nil {
					t.Fatal(err)
				}
			}
			check(nil)
			save(map[string]string{"a.b": "1", "c.d": "2"})
			check(map[string]string{"a.b": "1", "c.d": "2"})
			save(map[string]string{"c.d": "3"})
			check(map[string]string{"c.d": "3"})
			save(nil)
			check(nil)
			if err := c.open().SaveDefaults(map[string]string{"a": strings.Repeat("x", maxDocumentBytes)}); err == nil {
				t.Fatal("saved a document too large to read back")
			}
			for _, data := range []string{"", "null", `{"a":`, `{"a":1}`, "[]"} {
				c.damage(data)
				if got, err := c.open().LoadDefaults(); err == nil {
					t.Fatalf("%q was read as %v", data, got)
				}
			}
		})
	}
	wantClean(t, diskDir, 0)
}

func TestS3DefaultsErrorsAreNotAbsence(t *testing.T) {
	f := newFakeS3(t)
	s := f.open(t.TempDir())
	// A refusal, and a 404 that isn't about the object, such as a lost bucket.
	for _, status := range []int{403, 404} {
		f.setFail(func(string, string) int { return status })
		if got, err := s.LoadDefaults(); err == nil || errors.Is(err, fs.ErrNotExist) {
			t.Fatalf("status %d: got %v, %v", status, got, err)
		}
		if err := s.SaveDefaults(nil); err == nil || strings.Contains(err.Error(), serverText) {
			t.Fatalf("status %d: got %v", status, err)
		}
	}
}
