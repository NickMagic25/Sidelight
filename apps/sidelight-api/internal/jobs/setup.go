package jobs

import (
	"net/netip"
	"net/url"
	"regexp"
)

const SetupSocket = "setup.sock"

type SetupRequest struct {
	Action  string `json:"action"`
	Host    string `json:"host,omitempty"`
	Address string `json:"address,omitempty"`
	ID      string `json:"setupId,omitempty"`
}

var hostName = regexp.MustCompile("^[a-zA-Z0-9][a-zA-Z0-9.-]{0,127}$")
var pairingCode = regexp.MustCompile("^[0-9]{8}$")

func (r SetupRequest) Valid() bool {
	switch r.Action {
	case "status", "cancel":
		return r.Host == "" && r.Address == "" && ((r.Action == "status" && r.ID == "") || challengeID.MatchString(r.ID))
	case "link":
		return r.ID == "" && r.Address == "" && r.Host == ""
	case "receive":
		return r.ID == "" && r.Address == "" && hostName.MatchString(r.Host)
	case "probe":
		addr, err := netip.ParseAddr(r.Address)
		return r.ID == "" && r.Host == "" && err == nil && addr.Zone() == "" && (netip.MustParsePrefix("100.64.0.0/10").Contains(addr) || netip.MustParsePrefix("fd7a:115c:a1e0::/48").Contains(addr))
	}
	return false
}

type SetupReply struct {
	Status         string `json:"status"`
	Enabled        bool   `json:"enabled"`
	Enrolled       bool   `json:"enrolled"`
	Linked         bool   `json:"linked"`
	Address        string `json:"address"`
	DeviceWrites   bool   `json:"deviceWrites"`
	NewCertificate bool   `json:"newCertificate"`
	Step           string `json:"step"`
	ID             string `json:"setupId,omitempty"`
	PairingCode    string `json:"pairingCode,omitempty"`
	LoginURL       string `json:"loginUrl,omitempty"`
	Outcome        string `json:"outcome,omitempty"`
	Code           string `json:"code,omitempty"`
}

func SafeLoginURL(raw string) bool {
	u, err := url.Parse(raw)
	return err == nil && u.Scheme == "https" && u.Host == "login.tailscale.com" && u.User == nil && u.Path != "" && len(raw) <= 2048
}
func SafeSetupCode(code string) bool {
	switch code {
	case "not_allowed", "invalid_request", "busy", "time_limit", "cancelled", "internal_error", "already_enrolled", "code_mismatch", "trust_refused", "pairing_failed", "not_enrolled", "not_linked", "owner_mismatch", "server_changed", "approval_required", "sign_in_required", "tailscale_unavailable", "device_not_found", "device_offline", "device_unreachable", "device_identity_mismatch", "pairing_refused", "service_unavailable", "route_unconfirmed", "save_failed", "not_configured", "address_pinned", "setup_expired":
		return true
	}
	return false
}
func (r SetupReply) Valid(action string) bool {
	if r.Code != "" && !SafeSetupCode(r.Code) {
		return false
	}
	if r.Status == "error" {
		return r.Code != "" && r.LoginURL == "" && r.PairingCode == ""
	}
	return r.Status == "ok" && (r.ID == "" || challengeID.MatchString(r.ID)) &&
		(r.PairingCode == "" || (r.Step == "receive" && pairingCode.MatchString(r.PairingCode))) &&
		(r.LoginURL == "" || (r.Step == "link" && SafeLoginURL(r.LoginURL)))
}
