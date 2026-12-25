package catalog

import (
	"crypto/rand"
	"errors"
	"fmt"
	"io/fs"
	"path"
	"regexp"
	"slices"
	"strings"
)

const (
	writersDir   = "writers"
	writerIDFile = "writer-id"
)

var writerIDPattern = regexp.MustCompile(`^[A-Z2-7]{26}$`)

// writerID returns the ID that this staging folder signs its marker with,
// making one the first time. It must outlast a crash, as the marker does. It is
// not a secret.
func (b *bucketShelf) writerID() (string, error) {
	data, err := b.root.ReadFile(writerIDFile)
	if err == nil {
		if id := string(data); writerIDPattern.MatchString(id) {
			return id, nil
		}
		return "", errors.New("the stored writer ID is damaged")
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return "", fmt.Errorf("reading the writer ID: %w", err)
	}
	id := rand.Text()
	if err := (diskShelf{b.root}).replaceFile(writerIDFile, []byte(id)); err != nil {
		return "", fmt.Errorf("saving the writer ID: %w", err)
	}
	return id, nil
}

// acquire marks the prefix as in use, or fails if anything else has. It guards
// against starting a second API by accident, on a service whose lists are up to
// date: each writes its marker before it looks, so of two that start together
// at least one sees the other. It never removes a marker but its own.
func (b *bucketShelf) acquire() error {
	id, err := b.writerID()
	if err != nil {
		return err
	}
	b.writer = path.Join(writersDir, id)
	if err := b.write(b.writer, nil); err != nil {
		return b.abandon(fmt.Errorf("marking the S3 prefix as in use: %w", err))
	}
	if err := b.checkWriters(); err != nil {
		return b.abandon(err)
	}
	return nil
}

func (b *bucketShelf) checkWriters() error {
	markers, err := b.list(writersDir + "/")
	if err != nil {
		return err
	}
	if _, ok := markers[b.writer]; !ok {
		return errors.New("the storage service doesn't list this API's marker, so another API can't be ruled out")
	}
	delete(markers, b.writer)
	if len(markers) == 0 {
		return nil
	}
	var others []string
	for name := range markers {
		// Anything else may not be fit to log.
		if id := strings.TrimPrefix(name, writersDir+"/"); writerIDPattern.MatchString(id) {
			others = append(others, name)
		}
	}
	if len(others) == 0 {
		return fmt.Errorf("the S3 prefix holds something unknown under %s/", writersDir)
	}
	slices.Sort(others)
	return fmt.Errorf("the S3 prefix is in use by another API, or one that didn't shut down: %s", strings.Join(others, ", "))
}

// abandon takes back our marker after a failed start.
func (b *bucketShelf) abandon(err error) error {
	if releaseErr := b.release(); releaseErr != nil {
		return fmt.Errorf("%w (%w)", err, releaseErr)
	}
	return err
}

// release removes our marker. If that fails, an API with the same data folder
// can still start.
func (b *bucketShelf) release() error {
	if err := b.delete(b.writer); err != nil {
		return fmt.Errorf("removing this API's marker %s: %w", b.writer, err)
	}
	return nil
}
