package main

import (
	"fmt"
	"net/http/httptest"
	"testing"
	"time"

	"sidelight-api/internal/jobs"
)

func TestSkipUnreadableRelease(t *testing.T) {
	for _, code := range []string{"addons_unconfirmed", "ipa_invalid", "ipa_mismatch"} {
		for _, scenario := range []string{"later", "waiting", "manual"} {
			t.Run(code+"/"+scenario, func(t *testing.T) {
				f := newSourceFixture(t)
				src := f.followDemo()
				f.deviceReady(src)
				f.post(200, fmt.Sprintf(`{"action":"autoUpdate","id":%q,"autoUpdate":true}`, src.ID))
				publish := func(version string) sourceInfo {
					f.publish(version, true)
					return f.check(src.ID)
				}
				skipped := publish("2")
				var newer sourceInfo
				if scenario == "waiting" {
					newer = publish("3")
				}
				now := time.Now().UTC()
				refused := jobs.Result{Status: "needs_attention", Code: code}
				f.finish(refused, now)
				if scenario == "manual" {
					f.submit(httptest.NewRecorder(), "update", "device", skipped.AppID, nil, nil)
					if !f.active() || f.Operations[0].Automatic {
						t.Fatal("manual retry did not start")
					}
					f.finish(refused, now)
				}
				if scenario != "waiting" {
					f.retryDeferredUpdates(now.Add(time.Hour))
					if f.active() {
						t.Fatal("retried the refused release")
					}
					newer = publish("3")
				}
				f.retryDeferredUpdates(now.Add(time.Hour))
				if !newer.AutoUpdate || !f.active() || !f.Operations[0].Automatic || f.Operations[0].AppID != newer.AppID {
					t.Fatal("newer verified release was dropped", f.ledger)
				}
			})
		}
	}
}

func TestSourceDeferral(t *testing.T) {
	for _, scenario := range []string{"manual_retry", "manual_failure", "new_during_retry", "new_during_success", "new_during_unknown", "busy", "refresh_waiting", "new_release", "offline", "sleeping", "in_use", "unconfirmed", "declined", "opt_out", "reinstall"} {
		t.Run(scenario, func(t *testing.T) {
			f := newSourceFixture(t)
			src := f.followDemo()
			f.deviceReady(src)
			f.Installations[0].Options = &jobs.InstallOptions{StripAddons: true, Name: "Custom"}
			f.post(200, fmt.Sprintf(`{"action":"autoUpdate","id":%q,"autoUpdate":true}`, src.ID))
			now := time.Now().UTC()
			if scenario == "busy" {
				f.enqueue("refresh", "device", "different", "another.app", true, true, now)
			}
			if scenario == "refresh_waiting" {
				f.enqueue("refresh", "device", src.AppID, src.BundleID, true, true, now)
				f.finish(jobs.Result{Status: "retry", Code: "device_unreachable"}, now)
			}
			if scenario == "offline" {
				must(t, jobs.Write(f.spool+"/"+jobs.Heartbeat, jobs.Pulse{Device: jobs.Device{ID: "offline"}, CheckedAt: now}))
			}
			f.publish("2", true)
			upgraded := f.check(src.ID)
			if !upgraded.AutoUpdate {
				t.Fatal("dropped consent")
			}
			if scenario == "busy" || scenario == "offline" || scenario == "refresh_waiting" {
				if scenario == "refresh_waiting" {
					f.retryDeferredUpdates(now.Add(time.Hour))
					if f.active() {
						t.Fatal("interrupted refresh")
					}
					f.enqueue("refresh", "device", src.AppID, src.BundleID, true, true, now)
					f.finish(jobs.Result{Status: "succeeded", Code: "refreshed", InstalledBundleID: src.BundleID + ".ABCDE12345", ExpiresAt: now.Add(7 * 24 * time.Hour)}, now)
				}
				if upgraded.Code != "update_waiting" || f.Installations[0].Pending == nil {
					t.Fatal("not deferred")
				}
				f.Operations = nil
				must(t, jobs.Write(f.spool+"/"+jobs.Heartbeat, jobs.Pulse{Device: jobs.Device{ID: "device", Ready: true}, CheckedAt: now}))
			} else {
				if !f.active() {
					t.Fatal("missing update")
				}
				result := jobs.Result{Status: "retry", Code: "device_unreachable"}
				switch scenario {
				case "new_during_retry", "new_during_success", "new_during_unknown":
					f.publish("3", true)
					upgraded = f.check(src.ID)
					if upgraded.Version != "3" || !upgraded.AutoUpdate || upgraded.Code != "update_waiting" {
						t.Fatal(upgraded)
					}
					if scenario == "new_during_success" {
						result = jobs.Result{Status: "succeeded", Code: "updated", InstalledBundleID: src.BundleID + ".ABCDE12345", ExpiresAt: now.Add(7 * 24 * time.Hour)}
					} else if scenario == "new_during_unknown" {
						result = jobs.Result{Status: "uncertain", Code: "install_unconfirmed"}
					}
				case "manual_retry", "manual_failure":
					f.finish(result, now)
					if f.Installations[0].Pending == nil {
						t.Fatal("expected deferred update")
					}
					f.submit(httptest.NewRecorder(), "update", "device", upgraded.AppID, nil, nil)
					if !f.active() || f.Operations[0].Automatic {
						t.Fatal("manual update was not queued")
					}
					if scenario == "manual_failure" {
						result = jobs.Result{Status: "needs_attention", Code: "app_conflict"}
					}
				}
				switch scenario {
				case "unconfirmed":
					result = jobs.Result{Status: "uncertain", Code: "install_unconfirmed"}
				case "declined":
					result = jobs.Result{Status: "needs_attention", Code: "app_conflict"}
				case "in_use":
					result.Code = "app_in_use"
				}
				f.finish(result, now)
				if scenario != "new_during_success" {
					f.retryDeferredUpdates(now.Add(time.Minute))
				}
				if f.active() {
					t.Fatal("retried too early")
				}
				if scenario == "new_release" {
					f.publish("3", true)
					upgraded = f.check(src.ID)
					if upgraded.Version != "3" || !upgraded.AutoUpdate || !f.active() || f.Operations[0].AppID != upgraded.AppID {
						t.Fatal("did not take newest verified update", upgraded)
					}
					return
				}
				if scenario == "opt_out" {
					f.post(200, fmt.Sprintf(`{"action":"autoUpdate","id":%q,"autoUpdate":false}`, src.ID))
				}
				if scenario == "reinstall" {
					f.Installations[0].Generation = "different"
				}
			}
			f.retryDeferredUpdates(now.Add(31 * time.Minute))
			switch scenario {
			case "manual_failure", "new_during_unknown", "unconfirmed", "declined", "opt_out", "reinstall":
				if f.active() || f.Installations[0].Pending != nil {
					t.Fatal("unsafe retry")
				}
			default:
				if !f.active() || f.Installations[0].Pending != nil || f.Operations[0].AppID != upgraded.AppID || !f.Operations[0].Automatic || f.Operations[0].Options == nil || f.Operations[0].Options.Name != "Custom" {
					t.Fatal("missing verified retry", f.ledger)
				}
			}
		})
	}
}
