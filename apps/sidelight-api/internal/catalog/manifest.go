package catalog

import (
	"archive/zip"
	"errors"
	"fmt"
	"io"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/micromdm/plist"
)

const (
	// maxInspectBytes bounds what is read of an archive to describe it, which
	// is mostly its table of contents. An app of 100,000 files needs about half.
	maxInspectBytes = 32 << 20
	// maxManifestBytes bounds the unpacked Info.plist. Real ones are far smaller.
	maxManifestBytes = 4 << 20
	// maxTextRunes bounds each piece of text taken from it.
	maxTextRunes = 255
)

var bundleIDPattern = regexp.MustCompile(`^[A-Za-z0-9._-]{1,255}$`)

// infoPlist is the part of an app's Info.plist that the library uses.
type infoPlist struct {
	BundleID     string `plist:"CFBundleIdentifier"`
	DisplayName  string `plist:"CFBundleDisplayName"`
	Name         string `plist:"CFBundleName"`
	ShortVersion string `plist:"CFBundleShortVersionString"`
	Version      string `plist:"CFBundleVersion"`
}

// inspect reads an IPA's description from its one app's Info.plist. It unpacks
// nothing else and writes nothing.
func inspect(archive io.ReaderAt, size int64) (App, error) {
	in := &boundedReaderAt{r: archive, left: maxInspectBytes}
	app, err := describe(in, size)
	if in.err != nil {
		// Storage failed, which says nothing about the archive.
		return App{}, fmt.Errorf("reading an upload back: %w", in.err)
	}
	return app, err
}

func describe(archive io.ReaderAt, size int64) (App, error) {
	contents, err := zip.NewReader(archive, size)
	if err != nil {
		return App{}, invalid("it isn't a complete ZIP archive")
	}
	manifest, folder, err := findManifest(contents.File)
	if err != nil {
		return App{}, err
	}
	data, err := readManifest(manifest)
	if err != nil {
		return App{}, err
	}
	var info infoPlist
	if err := plist.Unmarshal(data, &info); err != nil {
		return App{}, invalid("its Info.plist can't be read")
	}
	app, err := info.app(folder)
	if err != nil {
		return App{}, err
	}
	app.Addons = addonFolders(contents.File, folder)
	return app, nil
}

// Match the desktop signer's folder keys. Nested widgets in a Watch app go
// with that app. Read only the ZIP directory, never an extension's contents.
// Omit the list altogether if it cannot be offered as one bounded choice.
func addonFolders(files []*zip.File, folder string) []string {
	root := "Payload/" + folder + ".app/"
	names := []string{}
	seen := make(map[string]bool)
	for _, file := range files {
		inside, ok := strings.CutPrefix(file.Name, root)
		if !ok {
			continue
		}
		parent, rest, _ := strings.Cut(inside, "/")
		child, _, ok := strings.Cut(rest, "/")
		if !ok {
			continue
		}
		var name string
		switch {
		case parent == "PlugIns" && strings.HasSuffix(child, ".appex"):
			name = child
		case (parent == "Watch" || parent == "AppClips") && strings.HasSuffix(child, ".app"):
			name = parent + "/" + child
		default:
			continue
		}
		// Without the UTF-8 flag, ZIP readers can interpret the same
		// non-ASCII bytes as different folder names (including CP437).
		if file.Flags&0x800 == 0 && strings.IndexFunc(name, func(r rune) bool { return r >= utf8.RuneSelf }) >= 0 {
			return nil
		}
		if !seen[name] {
			if len(names) >= maxAddons || len(name) > 255 {
				return nil
			}
			seen[name] = true
			names = append(names, name)
		}
	}
	slices.Sort(names)
	if !ValidAddons(names) {
		return nil
	}
	return names
}

const maxAddons = 64

// ValidAddons checks a canonical sorted set of add-on identifiers. A request
// must also be a subset of the selected app's own list on first install.
func ValidAddons(names []string) bool {
	if len(names) > maxAddons {
		return false
	}
	total := 0
	for i, name := range names {
		total += len(name)
		if total > 8192 || len(name) > 255 || (i > 0 && names[i-1] >= name) ||
			!utf8.ValidString(name) || strings.ContainsFunc(name, unicode.IsControl) {
			return false
		}
		base, suffix := name, ".appex"
		if strings.HasPrefix(name, "Watch/") || strings.HasPrefix(name, "AppClips/") {
			_, base, _ = strings.Cut(name, "/")
			suffix = ".app"
		}
		if strings.ContainsAny(base, "/\\") || len(base) <= len(suffix) || !strings.HasSuffix(base, suffix) {
			return false
		}
	}
	return true
}

// findManifest returns the Info.plist of the archive's only app, and the app's
// folder name without ".app".
func findManifest(files []*zip.File) (*zip.File, string, error) {
	var folder string
	var manifest *zip.File
	for _, file := range files {
		// Nothing is unpacked here, but whatever installs the app will do so.
		// A roundabout path could also pass off a second Info.plist unnoticed.
		if !filepath.IsLocal(file.Name) || path.Clean(file.Name) != strings.TrimSuffix(file.Name, "/") {
			return nil, "", invalid("it holds a file with an unsafe path")
		}
		inPayload, ok := strings.CutPrefix(file.Name, "Payload/")
		if !ok {
			continue
		}
		name, inApp, ok := strings.Cut(inPayload, "/")
		if !ok || !strings.HasSuffix(name, ".app") {
			continue
		}
		if folder != "" && folder != name {
			return nil, "", invalid("it holds more than one app")
		}
		folder = name
		if inApp != "Info.plist" {
			continue
		}
		if manifest != nil {
			return nil, "", invalid("its app has more than one Info.plist")
		}
		manifest = file
	}
	if folder == "" {
		return nil, "", invalid("it holds no app")
	}
	if manifest == nil {
		return nil, "", invalid("its app has no Info.plist")
	}
	return manifest, strings.TrimSuffix(folder, ".app"), nil
}

func readManifest(file *zip.File) ([]byte, error) {
	const encrypted = 0x1
	if file.Flags&encrypted != 0 || !file.Mode().IsRegular() {
		return nil, invalid("its Info.plist isn't an ordinary file")
	}
	unpacked, err := file.Open()
	if err != nil {
		return nil, invalid("its Info.plist can't be unpacked")
	}
	defer unpacked.Close()
	// The size the archive states isn't to be trusted. Reading to the end also
	// checks the checksum.
	data, err := io.ReadAll(io.LimitReader(unpacked, maxManifestBytes+1))
	if err != nil {
		return nil, invalid("its Info.plist can't be unpacked")
	}
	if len(data) > maxManifestBytes {
		return nil, invalid("its Info.plist is too large")
	}
	return data, nil
}

// app checks the manifest's text and fills in what may be missing from it.
func (info infoPlist) app(folder string) (App, error) {
	for _, text := range []*string{
		&info.DisplayName, &info.Name, &info.ShortVersion, &info.Version, &folder,
	} {
		*text = strings.TrimSpace(*text)
		if !utf8.ValidString(*text) || utf8.RuneCountInString(*text) > maxTextRunes ||
			strings.ContainsFunc(*text, unicode.IsControl) {
			return App{}, invalid("its name or version isn't usable text")
		}
	}
	app := App{
		Name:     firstNonEmpty(info.DisplayName, info.Name, folder),
		BundleID: info.BundleID,
		Version:  firstNonEmpty(info.ShortVersion, info.Version),
		Build:    info.Version,
	}
	switch {
	case !bundleIDPattern.MatchString(app.BundleID):
		return App{}, invalid("its app has no usable bundle ID")
	case app.Version == "":
		return App{}, invalid("its app has no version")
	case app.Name == "":
		return App{}, invalid("its app has no name")
	}
	return app, nil
}

func firstNonEmpty(texts ...string) string {
	for _, text := range texts {
		if text != "" {
			return text
		}
	}
	return ""
}

// InvalidMessage returns only our own diagnostic, even when the error
// is joined with a private filesystem error.
func InvalidMessage(err error) string {
	var reason *invalidReason
	if errors.As(err, &reason) && len(reason.message) > 0 {
		return strings.ToUpper(reason.message[:1]) + reason.message[1:] + "."
	}
	return "Choose an IPA with a valid application and Info.plist."
}

type invalidReason struct{ message string }

func (reason *invalidReason) Error() string { return ErrInvalid.Error() + ": " + reason.message }
func (*invalidReason) Unwrap() error        { return ErrInvalid }

// invalid explains an ErrInvalid. Reasons are fixed text, never the archive's
// own, so they are safe to show and log.
func invalid(reason string) error {
	return &invalidReason{reason}
}

var (
	errBadOffset  = errors.New("the archive points outside itself")
	errReadBudget = errors.New("the archive's table of contents is too large")
)

// boundedReaderAt stops an archive from having an unbounded table of contents
// loaded into memory, and remembers a failure of storage itself.
type boundedReaderAt struct {
	r    io.ReaderAt
	left int64
	err  error
}

func (b *boundedReaderAt) ReadAt(p []byte, off int64) (int, error) {
	if off < 0 {
		return 0, errBadOffset // A nonsense position in the archive, not a storage failure.
	}
	if int64(len(p)) > b.left {
		return 0, errReadBudget
	}
	n, err := b.r.ReadAt(p, off)
	b.left -= int64(n)
	if err != nil && err != io.EOF {
		b.err = err
	}
	return n, err
}
