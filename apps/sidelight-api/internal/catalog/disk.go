package catalog

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path"
)

const libraryDir = "library"

// diskShelf keeps archives in the same folder as uploads. Each has a folder of
// its own, which is renamed into place once complete:
//
//	library/apps/<id>/app.ipa   the upload, byte for byte
//	library/apps/<id>/app.json  its record
//	library/defaults.json       the defaults
//	library/incoming/           unfinished uploads and removals
type diskShelf struct{ root *os.Root }

// Open opens the library under dir, creating it if needed. It fails, rather
// than hiding an archive, if a stored one is damaged.
func Open(dir string) (*Store, error) {
	root, err := openRoot(dir, libraryDir)
	if err != nil {
		return nil, err
	}
	return newStore(root, diskShelf{root})
}

func (d diskShelf) load() (map[string]record, error) {
	if err := d.root.MkdirAll(appsDir, 0o700); err != nil {
		return nil, fmt.Errorf("creating the library: %w", err)
	}
	dir, err := d.root.Open(appsDir)
	if err != nil {
		return nil, fmt.Errorf("reading the library: %w", err)
	}
	defer dir.Close()
	names, err := dir.Readdirnames(-1)
	if err != nil {
		return nil, fmt.Errorf("reading the library: %w", err)
	}
	apps := make(map[string]record)
	for _, name := range names {
		if !isID(name) {
			continue // Not ours: a file manager's .DS_Store, say.
		}
		if apps[name], err = d.loadRecord(name); err != nil {
			return nil, damaged(name, err)
		}
	}
	return apps, nil
}

// loadRecord doesn't hash the archive again: that would read the whole library
// at every start.
func (d diskShelf) loadRecord(id string) (record, error) {
	data, err := d.root.ReadFile(path.Join(appsDir, id, recordFile))
	if err != nil {
		return record{}, err
	}
	info, err := d.root.Lstat(path.Join(appsDir, id, archiveFile))
	if err != nil {
		return record{}, err
	}
	if !info.Mode().IsRegular() {
		return record{}, errors.New("it isn't an ordinary file")
	}
	return parseRecord(data, id, info.Size())
}

func (d diskShelf) put(staging string, rec record) error {
	data, err := json.Marshal(rec)
	if err != nil {
		return err
	}
	if err := d.writeFile(path.Join(staging, recordFile), data); err != nil {
		return err
	}
	if err := d.syncDir(staging); err != nil {
		return err
	}
	place := path.Join(appsDir, rec.App.ID)
	if err := d.root.Rename(staging, place); err != nil {
		return err
	}
	if err := d.syncDir(appsDir); err != nil {
		return errors.Join(err, d.root.Rename(place, staging))
	}
	return nil
}

func (d diskShelf) open(_ context.Context, rec record) (*os.File, error) {
	return d.root.Open(path.Join(appsDir, rec.App.ID, archiveFile))
}

func (d diskShelf) remove(id string) (bool, error) {
	trash := path.Join(incomingDir, rand.Text())
	if err := d.root.Rename(path.Join(appsDir, id), trash); err != nil {
		return false, err
	}
	if err := d.syncDir(appsDir); err != nil {
		return true, err
	}
	if err := d.root.RemoveAll(trash); err != nil {
		return true, fmt.Errorf("%w: %w", ErrCleanup, err)
	}
	return true, nil
}

func (d diskShelf) readDefaults() ([]byte, error) {
	return d.root.ReadFile(defaultsFile)
}

func (d diskShelf) writeDefaults(data []byte) error { return d.replaceFile(defaultsFile, data) }

func (d diskShelf) release() error { return nil }

func (d diskShelf) replaceFile(name string, data []byte) error {
	staged := path.Join(incomingDir, rand.Text())
	if err := d.writeFile(staged, data); err != nil {
		return errors.Join(err, d.root.RemoveAll(staged))
	}
	if err := d.root.Rename(staged, name); err != nil {
		return errors.Join(err, d.root.RemoveAll(staged))
	}
	return d.syncDir(".")
}

func (d diskShelf) writeFile(name string, data []byte) error {
	file, err := d.root.OpenFile(name, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return err
	}
	defer file.Close()
	if _, err := file.Write(data); err != nil {
		return err
	}
	return file.Sync()
}

// syncDir makes the names in a folder last through a power cut.
func (d diskShelf) syncDir(name string) error {
	dir, err := d.root.Open(name)
	if err != nil {
		return err
	}
	defer dir.Close()
	return dir.Sync()
}
