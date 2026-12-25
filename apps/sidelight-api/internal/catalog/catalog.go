// Package catalog keeps uploaded IPA files, and what each says about itself, in
// a private folder or in an S3-compatible bucket.
//
// An archive is known by the SHA-256 of its bytes and never changes once added.
// A failed or interrupted change leaves either the whole archive or none of it.
//
// A Store is safe for concurrent use, but only one process may have a folder or
// a bucket prefix open: opening clears whatever an earlier process left
// unfinished. A bucket has a guard against doing so by accident, but the caller
// must keep a folder to one process.
package catalog

import (
	"cmp"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"math"
	"os"
	"path"
	"slices"
	"sync"
	"time"
)

// Errors a caller can tell apart with errors.Is. Any other error is a failure
// of the upload stream or of storage.
var (
	ErrInvalid   = errors.New("not a usable IPA")
	ErrTooLarge  = errors.New("the archive is too large")
	ErrNotFound  = errors.New("no such archive")
	ErrDuplicate = errors.New("the archive is already in the library")
	ErrCleanup   = errors.New("archive removed, cleanup will retry at startup")
)

const (
	appsDir      = "apps"
	incomingDir  = "incoming"
	archiveFile  = "app.ipa"
	recordFile   = "app.json"
	defaultsFile = "defaults.json"

	// maxDocumentBytes bounds the JSON documents kept beside the archives.
	maxDocumentBytes = 4 << 20
)

// App describes one stored archive. Name, BundleID, Version and Build come from
// the upload: treat them as untrusted text.
type App struct {
	ID        string   `json:"id"`
	Name      string   `json:"name"`
	BundleID  string   `json:"bundleId"`
	Version   string   `json:"version"`
	Build     string   `json:"build"`
	Addons    []string `json:"addons,omitzero"` // nil for unknown, [] for an app with none
	SizeBytes int64    `json:"sizeBytes"`
	// UploadedAt is in UTC and whole seconds, which every RFC 3339 reader
	// takes. Swift's standard one refuses fractions.
	UploadedAt time.Time `json:"uploadedAt"`
}

func (app App) clone() App {
	app.Addons = slices.Clone(app.Addons)
	return app
}

// record is what an archive's app.json holds.
type record struct {
	App App `json:"app"`
	// AddedAt orders uploads made within the same second.
	AddedAt time.Time `json:"addedAt"`
}

// shelf is where finished archives are kept. The Store never makes two changes
// to the same archive at once.
type shelf interface {
	// load clears unfinished changes and returns every archive's record. It
	// fails, rather than hiding an archive, if a stored one is damaged.
	load() (map[string]record, error)
	// put keeps the archive in a staging folder. If it fails, it leaves nothing
	// that the next load would list.
	put(staging string, rec record) error
	// open returns the archive's bytes for the caller to close. Once it has
	// returned, ctx no longer matters.
	open(ctx context.Context, rec record) (*os.File, error)
	// remove reports whether the archive is gone, which it can be despite an
	// error in clearing up.
	remove(id string) (gone bool, err error)
	// readDefaults returns fs.ErrNotExist if none were ever written.
	readDefaults() ([]byte, error)
	// writeDefaults replaces the whole document or leaves it as it was.
	writeDefaults(data []byte) error
	// release lets another process open the shelf. It may be repeated.
	release() error
}

var errClosed = errors.New("the library is closed")

// Store is an open library.
type Store struct {
	root  *os.Root // Holds incomingDir, where uploads are checked.
	shelf shelf

	mu   sync.RWMutex
	apps map[string]record

	// changing holds a *sync.Mutex for each archive ever changed.
	changing sync.Map

	// using is read-locked by whatever uses the shelf, and guards closed.
	using  sync.RWMutex
	closed bool
}

func newStore(root *os.Root, shelf shelf) (*Store, error) {
	apps, err := shelf.load()
	if err != nil {
		return nil, errors.Join(err, shelf.release(), root.Close())
	}
	return &Store{root: root, shelf: shelf, apps: apps}, nil
}

// Close lets another process open the library. Call it once nothing uses the
// Store any more: it fails, and changes nothing, if something still does. Files
// from Archive stay open. Afterwards every method that reaches storage fails.
//
// If storage fails, Close may be called again. Otherwise, or after a crash, a
// bucket can only be opened again with the same data folder.
func (s *Store) Close() error {
	if !s.using.TryLock() {
		return errors.New("closing the library: it is still in use")
	}
	defer s.using.Unlock()
	// Even a failed release may have worked, and another process taken over.
	s.closed = true
	if err := errors.Join(s.shelf.release(), s.root.Close()); err != nil {
		return fmt.Errorf("closing the library: %w", err)
	}
	return nil
}

// use holds off Close until done is called.
func (s *Store) use() (done func(), err error) {
	s.using.RLock()
	if s.closed {
		s.using.RUnlock()
		return nil, errClosed
	}
	return s.using.RUnlock, nil
}

// openRoot opens the folder called name in dir, with an empty incomingDir in it.
func openRoot(dir, name string) (*os.Root, error) {
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, fmt.Errorf("creating the data folder: %w", err)
	}
	data, err := os.OpenRoot(dir)
	if err != nil {
		return nil, fmt.Errorf("opening the data folder: %w", err)
	}
	defer data.Close()
	if err := data.MkdirAll(name, 0o700); err != nil {
		return nil, fmt.Errorf("creating the library: %w", err)
	}
	root, err := data.OpenRoot(name)
	if err != nil {
		return nil, fmt.Errorf("opening the library: %w", err)
	}
	if err := (diskShelf{data}).syncDir("."); err != nil {
		root.Close()
		return nil, fmt.Errorf("creating the library: %w", err)
	}
	if err := root.RemoveAll(incomingDir); err != nil {
		root.Close()
		return nil, fmt.Errorf("clearing unfinished uploads: %w", err)
	}
	if err := root.Mkdir(incomingDir, 0o700); err != nil {
		root.Close()
		return nil, fmt.Errorf("creating the upload folder: %w", err)
	}
	return root, nil
}

// lock waits for any change to one archive to finish and holds off the next.
func (s *Store) lock(id string) (unlock func()) {
	mu, _ := s.changing.LoadOrStore(id, new(sync.Mutex))
	mu.(*sync.Mutex).Lock()
	return mu.(*sync.Mutex).Unlock
}

func (s *Store) record(id string) (record, bool) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	rec, ok := s.apps[id]
	return rec, ok
}

// List returns every archive, newest first. The slice is never nil.
func (s *Store) List() ([]App, error) {
	s.mu.RLock()
	records := make([]record, 0, len(s.apps))
	for _, rec := range s.apps {
		records = append(records, rec)
	}
	s.mu.RUnlock()

	slices.SortFunc(records, func(a, b record) int {
		return cmp.Or(b.AddedAt.Compare(a.AddedAt), cmp.Compare(a.App.ID, b.App.ID))
	})
	apps := make([]App, len(records))
	for i, rec := range records {
		apps[i] = rec.App.clone()
	}
	return apps, nil
}

// Get returns one archive's description, or ErrNotFound.
func (s *Store) Get(id string) (App, error) {
	rec, ok := s.record(id)
	if !ok {
		return App{}, ErrNotFound
	}
	return rec.App.clone(), nil
}

// Archive is ArchiveContext for a caller that never gives up.
func (s *Store) Archive(id string) (*os.File, error) {
	return s.ArchiveContext(context.Background(), id)
}

// ArchiveContext opens the original upload, or returns ErrNotFound. The caller
// closes it. Deleting the archive doesn't interrupt a file already open.
//
// From a bucket, the whole archive is first downloaded and checked. Its copy
// takes up local space until it is closed. If ctx ends before that is done, the
// download stops, nothing of it is kept, and the error wraps ctx's own.
func (s *Store) ArchiveContext(ctx context.Context, id string) (*os.File, error) {
	done, err := s.use()
	if err != nil {
		return nil, err
	}
	defer done()
	// Only an ID the library already holds becomes part of a path.
	rec, ok := s.record(id)
	if !ok {
		return nil, ErrNotFound
	}
	file, err := s.shelf.open(ctx, rec)
	if err != nil {
		if ctx.Err() != nil {
			// Nobody is waiting for a better answer.
			return nil, fmt.Errorf("opening a stored archive: %w", ctx.Err())
		}
		// It may have been deleted in the meantime.
		defer s.lock(id)()
		if _, ok := s.record(id); !ok {
			return nil, ErrNotFound
		}
		return nil, fmt.Errorf("opening a stored archive: %w", err)
	}
	return file, nil
}

// Add stores an upload of at most limit bytes. It returns ErrTooLarge,
// ErrInvalid or ErrDuplicate for an upload it won't take, and wraps body's own
// error if reading it fails. Nothing is kept unless Add succeeds.
func (s *Store) Add(body io.Reader, limit int64) (app App, err error) {
	return s.AddChecked(body, limit, nil)
}

// AddChecked lets a source check the digest and app metadata before anything
// becomes visible. The check also runs for duplicates, before ErrDuplicate.
func (s *Store) AddChecked(body io.Reader, limit int64, check func(App) error) (app App, err error) {
	done, err := s.use()
	if err != nil {
		return App{}, err
	}
	defer done()
	staging := path.Join(incomingDir, rand.Text())
	if err := s.root.Mkdir(staging, 0o700); err != nil {
		return App{}, fmt.Errorf("preparing an upload: %w", err)
	}
	// Once the upload is in place there is nothing here to remove.
	defer func() {
		if clearErr := s.root.RemoveAll(staging); clearErr != nil && err != nil {
			err = errors.Join(err, fmt.Errorf("clearing a failed upload: %w", clearErr))
		}
	}()

	app, err = s.receive(path.Join(staging, archiveFile), body, limit)
	if err != nil {
		return App{}, err
	}
	now := time.Now().UTC()
	app.UploadedAt = now.Truncate(time.Second)
	if check != nil {
		if err := check(app.clone()); err != nil {
			return App{}, err
		}
	}
	rec := record{App: app, AddedAt: now}

	defer s.lock(app.ID)()
	if _, ok := s.record(app.ID); ok {
		return App{}, ErrDuplicate
	}
	if err := s.shelf.put(staging, rec); err != nil {
		return App{}, fmt.Errorf("adding an archive: %w", err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.apps[app.ID] = rec
	return app.clone(), nil
}

// receive writes body to name and returns what the archive says about itself.
func (s *Store) receive(name string, body io.Reader, limit int64) (App, error) {
	file, err := s.root.OpenFile(name, os.O_RDWR|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return App{}, fmt.Errorf("preparing an upload: %w", err)
	}
	defer file.Close()

	// One byte past the limit is enough to know that it was passed.
	limit = min(max(limit, 0), math.MaxInt64-1)
	hash := sha256.New()
	size, err := io.Copy(io.MultiWriter(file, hash), io.LimitReader(body, limit+1))
	if err != nil {
		return App{}, fmt.Errorf("receiving an upload: %w", err)
	}
	if size > limit {
		return App{}, ErrTooLarge
	}
	app, err := inspect(file, size)
	if err != nil {
		return App{}, err
	}
	if err := file.Sync(); err != nil {
		return App{}, fmt.Errorf("saving an upload: %w", err)
	}
	app.ID = hex.EncodeToString(hash.Sum(nil))
	app.SizeBytes = size
	return app, nil
}

// Delete removes one archive, or returns ErrNotFound. Other versions of the
// same app stay. With ErrCleanup the archive is gone, but not yet all its files.
func (s *Store) Delete(id string) error {
	done, err := s.use()
	if err != nil {
		return err
	}
	defer done()
	if _, ok := s.record(id); !ok {
		return ErrNotFound
	}
	defer s.lock(id)()
	if _, ok := s.record(id); !ok {
		return ErrNotFound
	}
	gone, err := s.shelf.remove(id)
	if gone {
		s.mu.Lock()
		delete(s.apps, id)
		s.mu.Unlock()
	}
	if err != nil {
		return fmt.Errorf("removing an archive: %w", err)
	}
	return nil
}

// LoadDefaults returns the map last given to SaveDefaults, or an empty one.
func (s *Store) LoadDefaults() (map[string]string, error) {
	done, err := s.use()
	if err != nil {
		return nil, err
	}
	defer done()
	data, err := s.shelf.readDefaults()
	if errors.Is(err, fs.ErrNotExist) {
		return map[string]string{}, nil
	}
	if err != nil {
		return nil, fmt.Errorf("reading the defaults: %w", err)
	}
	var defaults map[string]string
	if err := json.Unmarshal(data, &defaults); err != nil || defaults == nil {
		return nil, errors.New("the stored defaults are damaged")
	}
	return defaults, nil
}

// SaveDefaults replaces the stored map, which means nothing to the Store.
func (s *Store) SaveDefaults(defaults map[string]string) error {
	done, err := s.use()
	if err != nil {
		return err
	}
	defer done()
	if defaults == nil {
		defaults = map[string]string{}
	}
	data, err := json.Marshal(defaults)
	if err != nil {
		return fmt.Errorf("saving the defaults: %w", err)
	}
	if len(data) > maxDocumentBytes {
		return errors.New("saving the defaults: there are too many")
	}
	if err := s.shelf.writeDefaults(data); err != nil {
		return fmt.Errorf("saving the defaults: %w", err)
	}
	return nil
}

// parseRecord reads the record of the archive called id, whose stored size is
// size.
func parseRecord(data []byte, id string, size int64) (record, error) {
	var rec record
	switch err := json.Unmarshal(data, &rec); {
	case err != nil:
		return rec, errors.New("its record can't be read")
	case rec.App.ID != id:
		return rec, errors.New("its record is for another archive")
	case rec.App.SizeBytes != size:
		return rec, errors.New("its size doesn't match its record")
	case !ValidAddons(rec.App.Addons):
		return rec, errors.New("its add-on list is invalid")
	}
	return rec, nil
}

func damaged(id string, err error) error {
	return fmt.Errorf("stored archive %s is damaged: %w", id, err)
}

// isID reports whether name has the form of an ID: 64 lowercase hex digits.
func isID(name string) bool {
	raw, err := hex.DecodeString(name)
	return err == nil && len(raw) == sha256.Size && hex.EncodeToString(raw) == name
}
