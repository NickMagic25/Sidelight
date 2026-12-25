// Package jobs defines the private, single-slot handoff between the API and
// the device worker. No login, pairing material or owner token crosses it.
package jobs

import (
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"time"
)

const (
	Ready     = "ready"
	Running   = "running"
	Heartbeat = "worker.json"
)

type Device struct {
	SigningTeam string `json:"signingTeam,omitempty"`
	ID          string `json:"id"`
	Name        string `json:"name"`
	Ready       bool   `json:"ready"`
	Reason      string `json:"reason"`
}

type Pulse struct {
	Device
	CheckedAt time.Time `json:"checkedAt"`
}

type Target struct {
	SigningTeam string    `json:"signingTeam,omitempty"`
	DeviceID    string    `json:"deviceId"`
	StartBy     time.Time `json:"startBy"`
}

// Request is the input to sidelight-enroll execute. Paths are always supplied
// by the worker. The request only selects the operation and the pinned release.
type Request struct {
	Options           *InstallOptions `json:"options,omitempty"`
	ExpectedAddons    []string        `json:"expectedAddons,omitzero"`
	Automatic         bool            `json:"automatic,omitempty"`
	ID                string          `json:"id"`
	Action            string          `json:"action"`
	AppID             string          `json:"appId"`
	BundleID          string          `json:"bundleId"`
	Version           string          `json:"version"`
	Build             string          `json:"build"`
	InstalledBundleID string          `json:"installedBundleId,omitempty"`
}

// InstallOptions are part of the installation identity and cannot change
// during an upgrade or a refresh.
type InstallOptions struct {
	Name           string   `json:"name,omitempty"`
	StripAddons    bool     `json:"stripAddons,omitempty"`
	RemovedAddons  []string `json:"removedAddons,omitempty"`
	SingleProfile  bool     `json:"singleProfile,omitempty"`
	FileSharing    bool     `json:"fileSharing,omitempty"`
	GameMode       bool     `json:"gameMode,omitempty"`
	ProMotion      bool     `json:"proMotion,omitempty"`
	IPadFullScreen bool     `json:"ipadFullScreen,omitempty"`
}

type Result struct {
	Status            string    `json:"status"`
	Code              string    `json:"code"`
	ExpiresAt         time.Time `json:"expiresAt,omitempty"`
	InstalledBundleID string    `json:"installedBundleId,omitempty"`
}

type Receipt struct {
	ID string `json:"id"`
	Result
}

var bundle = regexp.MustCompile("^[a-zA-Z0-9.-]{1,255}$")

// Never copy arbitrary strings from process output into public operation history.
func (r Result) Checked(action string, now time.Time) Result {
	valid := false
	switch r.Status {
	case "succeeded":
		expected := map[string]string{"install": "installed", "update": "updated", "refresh": "refreshed"}
		if r.Code != "" && r.Code == expected[action] && bundle.MatchString(r.InstalledBundleID) && r.ExpiresAt.After(now) {
			return r
		}
	case "needs_attention":
		switch r.Code {
		case "addons_unconfirmed":
			return r
		case "invalid_request", "not_configured", "writes_not_allowed", "enrollment_invalid", "device_identity_mismatch", "pairing_refused", "sign_in_required", "team_unavailable", "certificate_consent_required", "certificate_limit", "signing_blocked", "apple_refused", "ipa_invalid", "ipa_mismatch", "app_conflict", "app_missing", "version_mismatch", "too_large_for_route", "install_refused", "worker_unavailable", "target_changed", "expiry_unchanged":
			valid = true
		}
	case "retry":
		switch r.Code {
		case "busy", "app_in_use", "use_unconfirmed", "device_unreachable", "route_unconfirmed", "apple_unavailable", "no_space", "profile_refused", "time_limit", "interrupted", "internal_error", "archive_unavailable":
			valid = true
		}
	case "uncertain":
		switch r.Code {
		case "certificate_unconfirmed", "install_unconfirmed", "profile_unconfirmed", "verification_failed", "worker_interrupted", "receipt_invalid":
			valid = true
		}
	}
	if !valid {
		return Result{Status: "uncertain", Code: "receipt_invalid"}
	}
	return Result{Status: r.Status, Code: r.Code}
}

func Read(path string, value any) error {
	return ReadBounded(path, value, 4<<20)
}

// ReadBounded also serves the API ledger, which holds many jobs at once.
func ReadBounded(path string, value any, limit int64) error {
	f, err := os.Open(path)
	if err != nil {
		return err
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() || info.Size() > limit {
		return errors.New("invalid worker record")
	}
	dec := json.NewDecoder(io.LimitReader(f, limit))
	dec.DisallowUnknownFields()
	if err := dec.Decode(value); err != nil {
		return err
	}
	if dec.Decode(new(any)) != io.EOF {
		return errors.New("trailing worker data")
	}
	return nil
}

func SyncDir(dir string) error {
	d, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer d.Close()
	return d.Sync()
}

// Publish a single, completely written record, or keep the previous one.
func Write(path string, value any) error {
	dir := filepath.Dir(path)
	f, err := os.CreateTemp(dir, ".record-")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	if err = json.NewEncoder(f).Encode(value); err == nil {
		err = f.Sync()
	}
	if err = errors.Join(err, f.Close()); err != nil {
		return err
	}
	if err = os.Rename(f.Name(), path); err != nil {
		return err
	}
	return SyncDir(dir)
}
