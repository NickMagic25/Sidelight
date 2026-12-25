package catalog

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net/http"
	"net/url"
	"os"
	"path"
	"regexp"
	"strings"
	"sync"
	"time"

	"github.com/aws/aws-sdk-go-v2/aws"
	"github.com/aws/aws-sdk-go-v2/credentials"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/smithy-go"
)

const (
	// stagingDir is apart from a local library's folder, which OpenS3 leaves
	// alone.
	stagingDir = "s3-staging"

	requestTimeout  = time.Minute
	transferTimeout = 30 * time.Minute
	// parallelReads is how many records are read at once when opening.
	parallelReads = 8
)

// S3Options says where a bucket is and how to sign in to it. Nothing is taken
// from the environment or from AWS configuration files.
type S3Options struct {
	Endpoint  string // An http or https URL.
	Region    string // us-east-1 if empty, which most other services accept.
	Bucket    string
	Prefix    string // Holds this library and nothing else. May be empty.
	AccessKey string
	SecretKey string
}

// bucketShelf keeps archives in an S3-compatible bucket, under a prefix:
//
//	apps/<id>/app.ipa   the upload, byte for byte
//	apps/<id>/app.json  its record, without which it doesn't count as stored
//	defaults.json       the defaults
//	incoming/<id>       an empty marker while the archive is being changed
//	writers/<writer>    an empty marker while an API has the prefix open
//
// A bucket can't change two objects at once. The incoming marker tells an
// interrupted change, which load finishes, from a lost object, which it reports.
type bucketShelf struct {
	client *s3.Client
	bucket string
	prefix string // Empty, or ends in a slash.
	writer string // The name of our marker, once acquired.
	root   *os.Root
}

// OpenS3 opens the library in a bucket, which must exist. The bucket holds all
// of it; dir only needs room for archives on their way in and out. Errors
// never carry the service's own text or the credentials.
//
// It refuses a prefix that another API has open, or had open when it crashed.
// Only the crashed one's dir can open it again, so dir should be kept.
func OpenS3(dir string, opts S3Options) (*Store, error) {
	client, err := newClient(opts)
	if err != nil {
		return nil, err
	}
	root, err := openRoot(dir, stagingDir)
	if err != nil {
		return nil, err
	}
	b := &bucketShelf{client: client, bucket: opts.Bucket, root: root}
	if prefix := strings.Trim(opts.Prefix, "/"); prefix != "" {
		b.prefix = prefix + "/"
	}
	if err := b.acquire(); err != nil {
		return nil, errors.Join(err, root.Close())
	}
	return newStore(root, b)
}

// bucketPattern also keeps out ARNs, which would make the SDK choose a host.
var bucketPattern = regexp.MustCompile(`^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$`)

func newClient(opts S3Options) (*s3.Client, error) {
	endpoint, err := url.Parse(opts.Endpoint)
	if err != nil || (endpoint.Scheme != "http" && endpoint.Scheme != "https") || endpoint.Hostname() == "" ||
		endpoint.User != nil || endpoint.RawQuery != "" || endpoint.Fragment != "" {
		return nil, errors.New("the S3 endpoint must be an http or https URL without credentials or a query")
	}
	if !bucketPattern.MatchString(opts.Bucket) {
		return nil, errors.New("the S3 bucket name isn't valid")
	}
	if prefix := strings.Trim(opts.Prefix, "/"); prefix != "" && !fs.ValidPath(prefix) || prefix == "." {
		return nil, errors.New("the S3 prefix isn't valid")
	}
	if opts.AccessKey == "" || opts.SecretKey == "" {
		return nil, errors.New("the S3 access key and secret key are required")
	}
	if opts.Region == "" {
		opts.Region = "us-east-1"
	}

	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.Proxy = nil
	transport.DisableCompression = true
	transport.MaxIdleConnsPerHost = parallelReads
	// A service may check a whole upload before it answers.
	transport.ResponseHeaderTimeout = 2 * time.Minute
	return s3.New(s3.Options{
		BaseEndpoint: aws.String(opts.Endpoint),
		UsePathStyle: true,
		Region:       opts.Region,
		Credentials:  credentials.NewStaticCredentialsProvider(opts.AccessKey, opts.SecretKey, ""),
		HTTPClient: &http.Client{
			Transport:     transport,
			CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
		},
		// Not every compatible service knows the newer checksums. On the way in,
		// TLS protects the bytes, or the signature over plain http. On the way
		// out, they are checked against the archive's ID.
		RequestChecksumCalculation: aws.RequestChecksumCalculationWhenRequired,
		ResponseChecksumValidation: aws.ResponseChecksumValidationWhenRequired,
	}), nil
}

func recordKey(id string) string  { return path.Join(appsDir, id, recordFile) }
func archiveKey(id string) string { return path.Join(appsDir, id, archiveFile) }
func markerKey(id string) string  { return path.Join(incomingDir, id) }

func (b *bucketShelf) load() (map[string]record, error) {
	sizes, err := b.list("")
	if err != nil {
		return nil, err
	}
	for key := range sizes {
		id, ok := strings.CutPrefix(key, incomingDir+"/")
		if !ok || !isID(id) {
			continue
		}
		if _, stored := sizes[recordKey(id)]; stored {
			err = b.delete(markerKey(id))
		} else {
			err = b.erase(id)
			delete(sizes, archiveKey(id))
		}
		if err != nil {
			return nil, fmt.Errorf("clearing an unfinished change: %w", err)
		}
	}

	ids := make(map[string]bool)
	for key := range sizes {
		id, file, _ := strings.Cut(strings.TrimPrefix(key, appsDir+"/"), "/")
		if isID(id) && (file == archiveFile || file == recordFile) {
			ids[id] = true
		}
	}
	return b.loadRecords(ids, sizes)
}

func (b *bucketShelf) loadRecords(ids map[string]bool, sizes map[string]int64) (map[string]record, error) {
	var (
		mu       sync.Mutex
		wg       sync.WaitGroup
		firstErr error
		apps     = make(map[string]record)
		slots    = make(chan struct{}, parallelReads)
	)
	for id := range ids {
		slots <- struct{}{}
		mu.Lock()
		failed := firstErr != nil
		mu.Unlock()
		if failed {
			break
		}
		wg.Go(func() {
			defer func() { <-slots }()
			rec, err := b.loadRecord(id, sizes)
			mu.Lock()
			defer mu.Unlock()
			if err != nil && firstErr == nil {
				firstErr = err
			}
			apps[id] = rec
		})
	}
	wg.Wait()
	if firstErr != nil {
		return nil, firstErr
	}
	return apps, nil
}

func (b *bucketShelf) loadRecord(id string, sizes map[string]int64) (record, error) {
	size, ok := sizes[archiveKey(id)]
	if !ok {
		return record{}, damaged(id, errors.New("its IPA is missing"))
	}
	if _, ok := sizes[recordKey(id)]; !ok {
		return record{}, damaged(id, errors.New("its record is missing"))
	}
	data, err := b.read(recordKey(id))
	if err != nil {
		return record{}, fmt.Errorf("reading the record of archive %s: %w", id, err)
	}
	rec, err := parseRecord(data, id, size)
	if err != nil {
		return record{}, damaged(id, err)
	}
	return rec, nil
}

// put needs no check for an archive already there under the same ID: it could
// only hold the same bytes.
func (b *bucketShelf) put(staging string, rec record) error {
	id := rec.App.ID
	data, err := json.Marshal(rec)
	if err != nil {
		return err
	}
	file, err := b.root.Open(path.Join(staging, archiveFile))
	if err != nil {
		return err
	}
	defer file.Close()

	if err := b.write(markerKey(id), nil); err != nil {
		return err
	}
	err = b.upload(archiveKey(id), file, rec.App.SizeBytes, transferTimeout)
	if err == nil {
		err = b.write(recordKey(id), data)
	}
	if err != nil {
		if eraseErr := b.erase(id); eraseErr != nil {
			return fmt.Errorf("%w; the next start will clear what was sent (%w)", err, eraseErr)
		}
		return err
	}
	// The archive is stored. A marker left behind does it no harm.
	_ = b.delete(markerKey(id))
	return nil
}

// open downloads to a file with no name, whose space is freed when it closes.
func (b *bucketShelf) open(ctx context.Context, rec record) (_ *os.File, err error) {
	name := path.Join(incomingDir, rand.Text())
	file, err := b.root.OpenFile(name, os.O_RDWR|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return nil, err
	}
	defer func() {
		if err != nil {
			file.Close()
		}
	}()
	// Every copy has the same date, so that a broken download can be resumed.
	err = errors.Join(b.download(ctx, rec, file), b.root.Chtimes(name, rec.AddedAt, rec.AddedAt), b.root.Remove(name))
	if err != nil {
		return nil, err
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return nil, err
	}
	return file, nil
}

func (b *bucketShelf) download(ctx context.Context, rec record, file *os.File) error {
	ctx, cancel := context.WithTimeout(ctx, transferTimeout)
	defer cancel()
	object, err := b.client.GetObject(ctx, &s3.GetObjectInput{Bucket: &b.bucket, Key: b.key(archiveKey(rec.App.ID))})
	if err != nil {
		return safeError(err)
	}
	defer object.Body.Close()
	hash := sha256.New()
	size, err := io.Copy(io.MultiWriter(file, hash), io.LimitReader(object.Body, rec.App.SizeBytes+1))
	if err != nil {
		if pathErr := (*fs.PathError)(nil); errors.As(err, &pathErr) {
			return err // From the local file, not the service.
		}
		return errors.New("the download from storage broke off")
	}
	if size != rec.App.SizeBytes || hex.EncodeToString(hash.Sum(nil)) != rec.App.ID {
		return damaged(rec.App.ID, errors.New("its bytes have changed"))
	}
	return nil
}

func (b *bucketShelf) remove(id string) (bool, error) {
	if err := b.write(markerKey(id), nil); err != nil {
		return false, err
	}
	if err := b.delete(recordKey(id)); err != nil {
		return false, err
	}
	if err := b.erase(id); err != nil {
		return true, fmt.Errorf("%w: %w", ErrCleanup, err)
	}
	return true, nil
}

// erase deletes a marked archive. The order matters: a record must never be
// left without its IPA, nor an IPA without a record or marker.
func (b *bucketShelf) erase(id string) error {
	for _, key := range []string{recordKey(id), archiveKey(id), markerKey(id)} {
		if err := b.delete(key); err != nil {
			return err
		}
	}
	return nil
}

func (b *bucketShelf) readDefaults() ([]byte, error) { return b.read(defaultsFile) }

func (b *bucketShelf) writeDefaults(data []byte) error { return b.write(defaultsFile, data) }

func (b *bucketShelf) key(name string) *string { return aws.String(b.prefix + name) }

// list returns the size of every object whose name begins with start.
func (b *bucketShelf) list(start string) (map[string]int64, error) {
	sizes := make(map[string]int64)
	input := &s3.ListObjectsV2Input{Bucket: &b.bucket, Prefix: b.key(start)}
	seen := make(map[string]bool)
	for {
		page, err := b.listPage(input)
		if err != nil {
			return nil, fmt.Errorf("listing the library: %w", safeError(err))
		}
		for _, object := range page.Contents {
			if name, ok := strings.CutPrefix(aws.ToString(object.Key), b.prefix); ok {
				sizes[name] = aws.ToInt64(object.Size)
			}
		}
		if !aws.ToBool(page.IsTruncated) {
			return sizes, nil
		}
		// Stopping early would hide archives.
		next := aws.ToString(page.NextContinuationToken)
		if next == "" || seen[next] {
			return nil, errors.New("listing the library: the storage service sent an incomplete list")
		}
		seen[next] = true
		input.ContinuationToken = &next
	}
}

func (b *bucketShelf) listPage(input *s3.ListObjectsV2Input) (*s3.ListObjectsV2Output, error) {
	ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
	defer cancel()
	return b.client.ListObjectsV2(ctx, input)
}

// read returns a whole small object, or fs.ErrNotExist.
func (b *bucketShelf) read(name string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
	defer cancel()
	object, err := b.client.GetObject(ctx, &s3.GetObjectInput{Bucket: &b.bucket, Key: b.key(name)})
	if err != nil {
		return nil, safeError(err)
	}
	defer object.Body.Close()
	data, err := io.ReadAll(io.LimitReader(object.Body, maxDocumentBytes+1))
	if err != nil {
		return nil, errors.New("the download from storage broke off")
	}
	if len(data) > maxDocumentBytes {
		return nil, errors.New("the stored document is too large")
	}
	return data, nil
}

func (b *bucketShelf) write(name string, data []byte) error {
	return b.upload(name, bytes.NewReader(data), int64(len(data)), requestTimeout)
}

func (b *bucketShelf) upload(name string, body io.ReadSeeker, size int64, timeout time.Duration) error {
	ctx, cancel := context.WithTimeout(context.Background(), timeout)
	defer cancel()
	_, err := b.client.PutObject(ctx, &s3.PutObjectInput{
		Bucket: &b.bucket, Key: b.key(name), Body: body, ContentLength: &size,
		ContentType: aws.String("application/octet-stream"),
	})
	return safeError(err)
}

// delete succeeds if there is nothing to delete.
func (b *bucketShelf) delete(name string) error {
	ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
	defer cancel()
	_, err := b.client.DeleteObject(ctx, &s3.DeleteObjectInput{Bucket: &b.bucket, Key: b.key(name)})
	if err = safeError(err); errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	return err
}

// safeError replaces an SDK error, which can hold the service's text, hosts and
// request details, with one that is fit to log. Only a missing object, not a
// missing bucket, becomes fs.ErrNotExist.
func safeError(err error) error {
	var api smithy.APIError
	var response interface{ HTTPStatusCode() int }
	switch {
	case err == nil:
		return nil
	case errors.As(err, &api) && api.ErrorCode() == "NoSuchKey":
		return fs.ErrNotExist
	case errors.Is(err, context.DeadlineExceeded):
		return errors.New("the storage service took too long")
	case errors.As(err, &response) && response.HTTPStatusCode() != 0:
		return fmt.Errorf("the storage service answered with HTTP status %d", response.HTTPStatusCode())
	default:
		return errors.New("the storage service couldn't be used")
	}
}
