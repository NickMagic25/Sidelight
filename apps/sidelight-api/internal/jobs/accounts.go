package jobs

// Account control uses a private socket, never a job file. The API is the
// only network endpoint and the worker is the only holder of Apple sessions.
import (
	"bytes"
	"encoding/json"
	"io"
	"regexp"
	"strings"
	"time"
)

const (
	AccountSocket     = "accounts.sock"
	MaxAccountRequest = 16 << 10
	MaxAccountReply   = 1 << 20
	AccountTimeout    = 180 * time.Second
)

type AccountRequest struct {
	Action      string `json:"action"`
	Email       string `json:"email,omitempty"`
	Password    string `json:"password,omitempty"`
	ChallengeID string `json:"challengeId,omitempty"`
	Code        string `json:"code,omitempty"`
	PhoneID     string `json:"phoneId,omitempty"`
	AccountID   string `json:"accountId,omitempty"`
	TeamID      string `json:"teamId,omitempty"`
}

var challengeID = regexp.MustCompile("^[a-f0-9]{64}$")
var teamID = regexp.MustCompile("^[A-Z0-9]{10}$")

func (r AccountRequest) Valid() bool {
	// Require precisely the fields for the requested action. In particular a
	// password cannot accidentally follow a read-only request to another tool.
	want := AccountRequest{Action: r.Action}
	switch r.Action {
	case "accounts", "inventory":
	case "login":
		if strings.TrimSpace(r.Email) == "" || len(r.Email) > 320 || len(r.Password) == 0 || len(r.Password) > 4096 {
			return false
		}
		want.Email, want.Password = r.Email, r.Password
	case "code", "sms", "cancel":
		if !challengeID.MatchString(r.ChallengeID) {
			return false
		}
		want.ChallengeID = r.ChallengeID
		if r.Action == "code" {
			if len(r.Code) == 0 || len(r.Code) > 32 {
				return false
			}
			want.Code = r.Code
		}
		if r.Action == "sms" {
			if len(r.PhoneID) == 0 || len(r.PhoneID) > 64 {
				return false
			}
			want.PhoneID = r.PhoneID
		}
	case "select", "logout", "teams", "team", "certificates", "appIds":
		if len(r.AccountID) == 0 || len(r.AccountID) > 320 {
			return false
		}
		want.AccountID = r.AccountID
		if r.Action == "team" {
			if !teamID.MatchString(r.TeamID) {
				return false
			}
			want.TeamID = r.TeamID
		}
	default:
		return false
	}
	return r == want
}

type Account struct {
	ID       string `json:"id"`
	Email    string `json:"email"`
	TeamID   string `json:"teamId"`
	Selected bool   `json:"selected"`
	Expired  bool   `json:"expired"`
}
type Phone struct {
	ID     string `json:"id"`
	Ending string `json:"ending"`
}
type Team struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	Selected bool   `json:"selected"`
}
type Certificate struct {
	ID        string `json:"id"`
	Name      string `json:"name"`
	Machine   string `json:"machine"`
	ExpiresAt string `json:"expiresAt"`
	Server    bool   `json:"server"`
}
type AppID struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	BundleID string `json:"bundleId"`
}
type InstalledApp struct {
	ExpiresAt string `json:"expiresAt,omitempty"`
	BundleID  string `json:"bundleId"`
	Name      string `json:"name"`
	Version   string `json:"version"`
	Build     string `json:"build"`
	TeamID    string `json:"teamId"`
	Server    bool   `json:"server"`
}
type Profile struct {
	Old       bool   `json:"old"`
	Name      string `json:"name"`
	BundleID  string `json:"bundleId"`
	TeamID    string `json:"teamId"`
	ExpiresAt string `json:"expiresAt"`
}

// A closed reply type prevents raw session data, Apple errors or helper
// diagnostics from passing through the relay. Distinguish [] from absent.
type AccountReply struct {
	Status        string          `json:"status"`
	Code          string          `json:"code,omitempty"`
	ChallengeID   string          `json:"challengeId,omitempty"`
	Method        string          `json:"method,omitempty"`
	Phones        *[]Phone        `json:"phones,omitempty"`
	Accounts      *[]Account      `json:"accounts,omitempty"`
	Teams         *[]Team         `json:"teams,omitempty"`
	Certificates  *[]Certificate  `json:"certificates,omitempty"`
	AppIDs        *[]AppID        `json:"appIds,omitempty"`
	Apps          *[]InstalledApp `json:"apps,omitempty"`
	Profiles      *[]Profile      `json:"profiles,omitempty"`
	Model         string          `json:"model,omitempty"`
	System        string          `json:"system,omitempty"`
	DeveloperMode *bool           `json:"developerMode,omitempty"`
}

func AccountError(code string) AccountReply { return AccountReply{Status: "error", Code: code} }

func DecodeControl(data []byte, out any) bool {
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.DisallowUnknownFields()
	return dec.Decode(out) == nil && dec.Decode(new(any)) == io.EOF
}

func (r AccountReply) Valid(action string) bool {
	// Known JSON fields also need to belong to this result. For example, a
	// successful list cannot carry diagnostic text in code or method.
	want := AccountReply{Status: r.Status}
	switch r.Status {
	case "challenge":
		if action != "login" && action != "code" && action != "sms" {
			return false
		}
		// The helper omits the ID. Only the worker can issue one.
		if r.ChallengeID != "" && !challengeID.MatchString(r.ChallengeID) {
			return false
		}
		want.Method, want.Phones = r.Method, r.Phones
		want.Code, want.ChallengeID = r.Code, r.ChallengeID
		return r == want && (r.Method == "device" || r.Method == "sms") && r.Phones != nil && safeCode(r.Code)
	case "error":
		return r == AccountError(r.Code) && r.Code != "" && safeCode(r.Code)
	case "ok":
		switch action {
		case "teams":
			want.Teams = r.Teams
			return r == want && r.Teams != nil
		case "certificates":
			want.Certificates = r.Certificates
			return r == want && r.Certificates != nil
		case "appIds":
			want.AppIDs = r.AppIDs
			return r == want && r.AppIDs != nil
		case "inventory":
			want.Apps, want.Profiles = r.Apps, r.Profiles
			want.Model, want.System, want.DeveloperMode = r.Model, r.System, r.DeveloperMode
			return r == want && r.Apps != nil && r.Profiles != nil
		case "accounts", "login", "code", "sms", "cancel", "select", "logout", "team":
			want.Accounts = r.Accounts
			return r == want && r.Accounts != nil
		}
	}
	return false
}
func safeCode(code string) bool {
	switch code {
	case "", "code_empty", "code_asked_again", "new_identity", "codes_limited", "sms_failed", "sms_number_refused", "push_failed", "save_failed", "invalid_request", "cancelled", "credentials_refused", "account_locked", "extra_step_required", "sign_in_expired", "sign_in_refused", "computer_refused", "codes_paused", "too_many_codes", "developer_refused", "apple_unavailable", "anisette_unavailable", "account_not_found", "accounts_damaged", "no_space", "internal_error", "code_refused", "code_required", "sms_not_sent", "device_code_not_sent", "phone_refused", "use_last_code", "new_code_sent", "code_unchecked", "try_again", "team_pinned", "team_unavailable", "busy", "time_limit", "worker_unavailable", "challenge_expired", "sign_in_required", "not_configured", "enrollment_invalid", "device_identity_mismatch", "pairing_refused", "device_unreachable", "route_unconfirmed", "apple_refused", "interrupted":
		return true
	}
	return false
}
