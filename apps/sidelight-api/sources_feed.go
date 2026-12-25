package main

import (
	"bytes"
	"cmp"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"path"
	"regexp"
	"strconv"
	"strings"
	"unicode"
)

// Only the exported preview fields go to a client. An import re-resolves
// the preview and matches the whole choice, not an index in a changing list.
// A subscription follows a bundle ID or GitHub asset name across versions.
type sourceChoice struct {
	Key                    string `json:"key"`
	Name                   string `json:"name"`
	BundleID               string `json:"bundleId"`
	Version                string `json:"version"`
	Prerelease             bool   `json:"prerelease"`
	link, digest, selector string
}

func sourceHash(parts ...string) string {
	sum := sha256.Sum256([]byte(strings.Join(parts, "\x00")))
	return hex.EncodeToString(sum[:])
}

var (
	sourceBundle     = regexp.MustCompile(`^[a-zA-Z0-9._-]{1,255}$`)
	sourceVersion    = regexp.MustCompile(`^[0-9]+(\.[0-9]+)*$`)
	githubVersionTag = regexp.MustCompile(`^[0-9]+(\.[0-9]+)*([-+][A-Za-z0-9][A-Za-z0-9.-]*)?$`)
	githubRepo       = regexp.MustCompile(`^/([A-Za-z0-9-]+)/([A-Za-z0-9_.-]+)(/releases(/latest)?)?/?$`)
)

// Automatic upgrades never guess how to order alpha tags, build numbers or
// a version that only differs by trailing zeros. Don't overflow on long parts.
func higherVersion(proposed, current string) bool {
	if !sourceVersion.MatchString(proposed) || !sourceVersion.MatchString(current) {
		return false
	}
	a, b := strings.Split(proposed, "."), strings.Split(current, ".")
	for i := 0; i < max(len(a), len(b)); i++ {
		var x, y string
		if i < len(a) {
			x = strings.TrimLeft(a[i], "0")
		}
		if i < len(b) {
			y = strings.TrimLeft(b[i], "0")
		}
		if d := cmp.Or(cmp.Compare(len(x), len(y)), strings.Compare(x, y)); d != 0 {
			return d > 0
		}
	}
	return false
}

func archiveName(name string) bool {
	ext := strings.ToLower(path.Ext(name))
	return ext == ".ipa" || ext == ".tipa"
}

func (s *sourceStore) preview(ctx context.Context, link string, includePrereleases bool) (string, []sourceChoice, error) {
	u := sourceLink(link, true)
	if u == nil {
		return "", nil, invalidLink
	}
	var kind string
	var choices []sourceChoice
	isGitHub := strings.EqualFold(u.Hostname(), "github.com") || strings.EqualFold(u.Hostname(), "www.github.com")
	if includePrereleases && (!isGitHub || archiveName(u.Path)) {
		return "", nil, invalidSource
	}
	switch {
	case archiveName(u.Path):
		kind = "ipa"
		choices = []sourceChoice{{Name: path.Base(u.Path), link: link}}
	case isGitHub:
		kind = "github"
		repo := githubRepo.FindStringSubmatch(u.Path)
		if repo == nil || repo[2] == "." || repo[2] == ".." {
			return "", nil, invalidLink
		}
		endpoint := "https://api.github.com/repos/" + repo[1] + "/" + repo[2] + "/releases"
		if includePrereleases {
			endpoint += "?per_page=100"
		} else {
			endpoint += "/latest"
		}
		data, err := s.metadata(ctx, endpoint)
		if err != nil {
			return "", nil, err
		}
		choices, err = githubChoices(data, includePrereleases)
		if err != nil {
			return "", nil, err
		}
	default:
		kind = "feed"
		data, err := s.metadata(ctx, link)
		if err != nil {
			return "", nil, err
		}
		choices, err = feedChoices(data)
		if err != nil {
			return "", nil, err
		}
	}
	if len(choices) == 0 {
		return "", nil, noSourceApps
	}
	for i := range choices {
		c := &choices[i]
		if !sourceText(c.Name) || strings.ContainsRune(c.link, 0) || len(c.digest) > 128 || strings.ContainsRune(c.digest, 0) {
			return "", nil, invalidSource
		}
		c.Key = sourceHash(link, c.Name, c.BundleID, c.Version, c.link, c.digest)
		if includePrereleases {
			// Previewing a stable release must not authorize a subscription
			// to test builds, even when both lists currently offer the same file.
			c.Key = sourceHash(c.Key, "includePrereleases", strconv.FormatBool(c.Prerelease))
		}
	}
	return kind, choices, nil
}

func sourceText(x string) bool {
	return x != "" && len(x) <= 1024 && !strings.ContainsFunc(x, unicode.IsControl)
}

// Decode one entry at a time. In particular, a short JSON array of empty
// objects must not allocate a large slice of full app or release structures.
func sourceArray(raw json.RawMessage, limit int, read func(json.RawMessage) error) error {
	if len(raw) == 0 || string(raw) == "null" {
		return nil
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	if tok, err := dec.Token(); err != nil || tok != json.Delim('[') {
		return invalidSource
	}
	for dec.More() {
		if limit == 0 {
			return sourceTooLarge
		}
		limit--
		var item json.RawMessage
		if dec.Decode(&item) != nil {
			return invalidSource
		}
		if err := read(item); err != nil {
			return err
		}
	}
	return nil
}

func githubChoices(data []byte, includePrereleases bool) ([]sourceChoice, error) {
	if !includePrereleases {
		return githubAssets(data, false)
	}
	if !json.Valid(data) {
		return nil, invalidSource
	}
	// Like the desktop, offer the first published release with an app
	// from GitHub's most recent page, including stable releases.
	var choices []sourceChoice
	err := sourceArray(data, 100, func(raw json.RawMessage) error {
		if len(choices) != 0 {
			return nil
		}
		var err error
		choices, err = githubAssets(raw, true)
		return err
	})
	return choices, err
}

func githubAssets(data []byte, includePrereleases bool) ([]sourceChoice, error) {
	var release struct {
		Tag               string          `json:"tag_name"`
		Assets            json.RawMessage `json:"assets"`
		Draft, Prerelease bool
	}
	if json.Unmarshal(data, &release) != nil {
		return nil, invalidSource
	}
	if release.Draft || release.Prerelease && !includePrereleases {
		return nil, nil
	}
	if !sourceText(release.Tag) {
		return nil, invalidSource
	}
	var out []sourceChoice
	err := sourceArray(release.Assets, 10_000, func(raw json.RawMessage) error {
		var asset struct {
			Name, Digest, State string
			URL                 string `json:"browser_download_url"`
		}
		if json.Unmarshal(raw, &asset) != nil || !archiveName(asset.Name) || asset.State != "uploaded" || sourceLink(asset.URL, false) == nil {
			return nil
		}
		selector := asset.Name
		// Match App-v1.2.ipa to App-v1.3.ipa without merging distinct
		// flavours such as App-2.ipa and App-3.ipa by stripping all numbers.
		version := strings.TrimPrefix(strings.TrimPrefix(release.Tag, "v"), "V")
		if sourceVersion.MatchString(version) || includePrereleases && githubVersionTag.MatchString(version) {
			selector = strings.ReplaceAll(selector, version, "{version}")
		}
		digest := strings.TrimPrefix(strings.ToLower(asset.Digest), "sha256:")
		out = append(out, sourceChoice{Name: asset.Name, Version: release.Tag, Prerelease: release.Prerelease, link: asset.URL, digest: digest, selector: selector})
		return nil
	})
	return out, err
}

type feedRelease struct {
	Version  string          `json:"version"`
	Download string          `json:"downloadURL"`
	SHA256   string          `json:"sha256"`
	Beta     bool            `json:"isBeta"`
	Platform json.RawMessage `json:"platform"`
	URLs     json.RawMessage `json:"platformURLs"`
}

func isIOS(raw json.RawMessage) bool {
	return string(raw) == "0" || strings.EqualFold(string(raw), `"ios"`)
}

func (v feedRelease) file() string {
	if !sourceText(v.Version) || v.Beta {
		return ""
	}
	download := v.Download
	if len(v.Platform) > 0 && !isIOS(v.Platform) {
		download = ""
	}
	if len(v.URLs) > 0 && string(v.URLs) != "null" {
		// A platform-specific URL is authoritative. Never select a tvOS
		// release as a fallback for a missing iOS download.
		var iosDownload string
		if err := sourceArray(v.URLs, 32, func(raw json.RawMessage) error {
			download = ""
			var entry struct {
				Platform json.RawMessage
				Download string `json:"downloadURL"`
			}
			if json.Unmarshal(raw, &entry) != nil {
				return invalidSource
			}
			if isIOS(entry.Platform) && iosDownload == "" {
				iosDownload = entry.Download
			}
			return nil
		}); err != nil {
			return ""
		}
		if iosDownload != "" {
			download = iosDownload
		}
	}
	u := sourceLink(download, false)
	if u == nil || strings.Contains(strings.ToLower(path.Base(u.Path)), "tvos") {
		return ""
	}
	return download
}

func feedChoices(data []byte) ([]sourceChoice, error) {
	var feed struct{ Apps json.RawMessage }
	if json.Unmarshal(data, &feed) != nil || len(feed.Apps) == 0 {
		return nil, invalidSource
	}
	var out []sourceChoice
	seen := make(map[string]int)
	err := sourceArray(feed.Apps, 10_000, func(raw json.RawMessage) error {
		var app struct {
			Name     string
			BundleID string `json:"bundleIdentifier"`
			Beta     bool
			Versions json.RawMessage
			Channels json.RawMessage `json:"releaseChannels"`
		}
		if json.Unmarshal(raw, &app) != nil || app.Beta || !sourceBundle.MatchString(app.BundleID) {
			return nil
		}
		if !sourceText(app.Name) {
			app.Name = app.BundleID
		}
		offer := func(item json.RawMessage) error {
			var v feedRelease
			if json.Unmarshal(item, &v) != nil {
				return nil
			}
			link := v.file()
			if link == "" {
				return nil
			}
			c := sourceChoice{Name: app.Name, BundleID: app.BundleID, Version: v.Version, link: link, digest: strings.ToLower(v.SHA256), selector: app.BundleID}
			if i, found := seen[app.BundleID]; found {
				if higherVersion(c.Version, out[i].Version) {
					out[i] = c
				}
			} else {
				seen[app.BundleID] = len(out)
				out = append(out, c)
			}
			return nil
		}
		if err := sourceArray(app.Channels, 128, func(raw json.RawMessage) error {
			var ch struct {
				Track    string
				Releases json.RawMessage
			}
			if json.Unmarshal(raw, &ch) != nil || ch.Track != "" && !strings.EqualFold(ch.Track, "stable") {
				return nil
			}
			return sourceArray(ch.Releases, 10_000, offer)
		}); err != nil {
			return err
		}
		if err := sourceArray(app.Versions, 10_000, offer); err != nil {
			return err
		}
		if len(app.Channels) == 0 && len(app.Versions) == 0 {
			return offer(raw)
		}
		return nil
	})
	return out, err
}
