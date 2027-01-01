use super::*;
use anyhow::Context;
use std::sync::atomic::Ordering;
use tokio::time::timeout;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Receipt {
    pub status: String,
    pub code: String,
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub installed_bundle_id: String,
}

/// A bundle ID to give an app: only what Apple allows.
pub(super) fn bundle(s: &str) -> bool {
    (1..=255).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
}
impl Receipt {
    pub fn failure(status: &str, code: &str) -> Self {
        Self {
            status: status.into(),
            code: code.into(),
            expires_at: None,
            installed_bundle_id: String::new(),
        }
    }
    pub fn uncertain(code: &str) -> Self {
        Self::failure("uncertain", code)
    }
    fn retry(code: &str) -> Self {
        Self::failure("retry", code)
    }
    fn refused(code: &str) -> Self {
        Self::failure("needs_attention", code)
    }
    fn checked(self, op: &Job) -> Self {
        let valid = match self.status.as_str() {
            "succeeded" => {
                matches!(
                    (op.action.as_str(), self.code.as_str()),
                    ("install", "installed")
                        | ("update", "updated")
                        | ("refresh", "refreshed")
                        | ("export", "exported")
                ) && crate::valid_bundle_id(&self.installed_bundle_id)
                    && (op.action == "export"
                        || self.expires_at.is_some_and(|t| t > Utc::now())
                        || !by_account(&op.options))
            }
            "retry" => matches!(
                self.code.as_str(),
                "busy"
                    | "app_in_use"
                    | "use_unconfirmed"
                    | "device_unreachable"
                    | "route_unconfirmed"
                    | "apple_unavailable"
                    | "no_space"
                    | "profile_refused"
                    | "time_limit"
                    | "interrupted"
                    | "internal_error"
            ),
            "uncertain" => matches!(
                self.code.as_str(),
                "certificate_unconfirmed"
                    | "install_unconfirmed"
                    | "profile_unconfirmed"
                    | "verification_failed"
            ),
            "needs_attention" => matches!(
                self.code.as_str(),
                "invalid_request"
                    | "not_configured"
                    | "writes_not_allowed"
                    | "enrollment_invalid"
                    | "device_identity_mismatch"
                    | "pairing_refused"
                    | "sign_in_required"
                    | "team_unavailable"
                    | "certificate_consent_required"
                    | "certificate_limit"
                    | "signing_blocked"
                    | "apple_refused"
                    | "ipa_invalid"
                    | "ipa_mismatch"
                    | "app_conflict"
                    | "app_missing"
                    | "version_mismatch"
                    | "too_large_for_route"
                    | "install_refused"
                    | "replace_confirmation_required"
                    | "share_key_confirmation_required"
                    | "share_key_unsupported"
                    | "platform_mismatch"
                    | "asset_missing"
                    | "asset_invalid"
                    | "tweak_invalid"
                    | "entitlements_invalid"
                    | "certificate_revoked"
                    | "certificate_expired"
                    | "profile_missing"
                    | "profile_expired"
                    | "device_not_in_profile"
                    | "signed_otherwise"
            ),
            _ => false,
        };
        if valid {
            self
        } else {
            Self::uncertain("receipt_invalid")
        }
    }
}

pub(super) fn clean(scratch: &Path, l: &Ledger, startup: bool) -> Result<()> {
    for entry in fs::read_dir(scratch.join("exports"))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|n| n.strip_suffix(".ipa"))
            .filter(|id| valid_id(id))
        else {
            continue;
        };
        if !l
            .operations
            .iter()
            .any(|op| op.id == id && op.export_until.is_some_and(|t| t > Utc::now()))
        {
            fs::remove_file(entry.path())?;
        }
    }
    if startup {
        for entry in fs::read_dir(scratch.join("tmp"))? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".server-job-")
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
    }
    Ok(())
}
pub(super) async fn download(State(s): State<Shared>, Param(id): Param<String>) -> Response {
    let Ok(l) = load(&s) else {
        return storage_error();
    };
    if !valid_id(&id)
        || !l.operations.iter().any(|op| {
            op.id == id
                && op.action == "export"
                && op.status == "succeeded"
                && op.export_until.is_some_and(|t| t > Utc::now())
        })
    {
        return missing();
    }
    let mut opts = tokio::fs::OpenOptions::new();
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW);
    let Ok(file) = opts
        .read(true)
        .open(s.scratch.join("exports").join(format!("{id}.ipa")))
        .await
    else {
        return missing();
    };
    let Ok(meta) = file.metadata().await else {
        return storage_error();
    };
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
        (
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"signed.ipa\"".to_owned(),
        ),
        (header::CONTENT_LENGTH, meta.len().to_string()),
    ];
    (
        headers,
        axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(file)),
    )
        .into_response()
}

pub(super) async fn step(s: &AppState) -> Result<()> {
    if s.worker.available_permits() == 0 {
        return Ok(());
    }
    schedule::schedule(s).await?;
    // The permit is only for a job: held to look for one, it would tell someone "busy" with nothing running.
    let (_permit, job, prior, reserved) = {
        let _guard = s.gate.lock().await;
        let mut l = load(s)?;
        if !l.active() {
            return Ok(());
        }
        let Ok(permit) = s.worker.try_acquire() else {
            return Ok(());
        };
        if l.operations[0].status == "running" {
            // A stopped process may already have delivered an app. Never replay.
            let made = made_certificate(s, &l.operations[0]);
            l.finish(Receipt::uncertain("worker_interrupted"), Utc::now());
            if made {
                l.sign_again(Utc::now());
            }
            return l.save(s);
        }
        l.operations[0].status = "running".into();
        let job = l.operations[0].clone();
        let prior = l
            .index(&job.device_id, &job.bundle_id)
            .map(|n| l.installations[n].clone());
        l.save(s)?;
        let reserved = if job.action == "install" {
            l.reserved_ids(&job.device_id)
        } else {
            Vec::new()
        };
        (permit, job, prior, reserved)
    };
    let result = execute(s, &job, prior.as_ref(), &reserved).await;
    let made = made_certificate(s, &job);
    let mut stop = s.stop.subscribe();
    let mut saved = true;
    // A full disk mustn't turn what is known into a guess.
    loop {
        let done = record(s, &job, result.clone(), made).await;
        let fault = "Unable to save a finished job. Free some space. Trying again.";
        told(&mut saved, done.is_ok(), fault);
        s.unsaved.store(!saved, Ordering::Relaxed);
        if done.is_ok() || *stop.borrow() {
            return done;
        }
        tokio::select! {
            _=stop.changed()=>(),
            _=tokio::time::sleep(Duration::from_secs(5))=>(),
        }
    }
}

pub(super) async fn record(s: &AppState, job: &Job, result: Receipt, made: bool) -> Result<()> {
    let _guard = s.gate.lock().await;
    let mut l = load(s)?;
    let first = l.operations.first();
    if !first.is_some_and(|j| j.id == job.id && j.status == "running") {
        // An earlier try did save it, and failed only after that.
        return Ok(());
    }
    l.finish(result, Utc::now());
    if made {
        l.sign_again(Utc::now());
    }
    l.save(s)
}

/// Whether Apple made the team a new certificate for this job: its key was saved since the job was asked for.
pub(super) fn made_certificate(s: &AppState, job: &Job) -> bool {
    let keys = s.state.join("config/Sidelight/keys");
    by_account(&job.options)
        && devices::valid_team(&job.signing_team)
        && fs::metadata(keys.join(&job.signing_team).join("key.pem"))
            .and_then(|key| key.modified())
            .is_ok_and(|saved| DateTime::<Utc>::from(saved) >= job.created_at)
}
fn stage(
    dir: &Path,
    job: &Job,
    app: &catalog::App,
    prior: Option<&Installation>,
    reserved: &[String],
) -> Result<()> {
    let mut request = json!({"id":job.id,"action":job.action,"appId":app.id,"bundleId":app.bundle_id,"version":app.version,
        "build":app.build,"automatic":job.automatic,"confirmReplace":job.confirm_replace,"confirmShareKey":job.confirm_share_key});
    if !reserved.is_empty() {
        request["reservedBundleIds"] = json!(reserved);
    }
    if !job.options.is_null() {
        request["options"] = job.options.clone();
    }
    if job.options["removedAddons"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
    {
        request["expectedAddons"] = json!(app.addons.as_ref().context("unknown add-ons")?);
    }
    if matches!(job.action.as_str(), "refresh" | "update") {
        request["installedBundleId"] =
            json!(prior.context("missing installation")?.installed_bundle_id);
    }
    write_json(&dir.join("request.json"), &request)?;
    Ok(())
}

async fn execute(
    s: &AppState,
    job: &Job,
    prior: Option<&Installation>,
    reserved: &[String],
) -> Receipt {
    let Ok(d) = devices::resolve(s, &job.device_id) else {
        return Receipt::refused("target_changed");
    };
    if !valid_id(&job.id)
        || !valid_id(&job.app_id)
        || d.identity().unwrap_or_default() != job.identity
        || (job.action != "export" && (job.identity.is_empty() || !d.reason().is_empty()))
    {
        return Receipt::refused("target_changed");
    }
    if by_account(&job.options) {
        let pin = std::env::var("SIDELIGHT_TEAM_ID").unwrap_or_default();
        if !devices::valid_team(&job.signing_team)
            || !pin.is_empty() && pin != job.signing_team
            || matches!(job.action.as_str(), "install" | "export")
                && devices::selected(s) != job.signing_team
        {
            return Receipt::refused("target_changed");
        }
    }
    // Kept to the end of the job, so a renewal meanwhile doesn't take it away.
    let mounted = job.options["certificateId"].as_str();
    let mounted = mounted.and_then(|id| s.mounted.hold(id));
    if !assets::present(s, &job.options) {
        return match assets::awaited(s, &job.options) {
            true => Receipt::retry("asset_missing"),
            false => Receipt::refused("asset_missing"),
        };
    }
    let Ok(app) = s.catalog.get(&job.app_id).await else {
        return Receipt::retry("archive_unavailable");
    };
    if app.bundle_id != job.bundle_id {
        return Receipt::refused("ipa_mismatch");
    }
    if job.options["removedAddons"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
        && app.addons.is_none()
    {
        return Receipt::refused("addons_unconfirmed");
    }
    let Ok(tmp) = tempfile::Builder::new()
        .prefix(".server-job-")
        .tempdir_in(s.scratch.join("tmp"))
    else {
        return Receipt::retry("no_space");
    };
    let dir = tmp.path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).is_err() {
            return Receipt::retry("internal_error");
        }
    }
    if stage(dir, job, &app, prior, reserved).is_err() {
        return Receipt::retry("internal_error");
    }
    // The helper copies it and checks the copy.
    let Ok(ipa) = s.catalog.file(&app.id, &dir.join("app.ipa")).await else {
        return Receipt::retry("archive_unavailable");
    };
    let mut stop = s.stop.subscribe();
    if job.automatic && job.action == "update" {
        let Some(i) = prior else {
            return Receipt::refused("app_missing");
        };
        match crate::sources::authorized(s, &d.id, &i.generation, &job.app_id).await {
            Ok(true) => (),
            Ok(false) => return Receipt::refused("update_paused"),
            Err(()) => return Receipt::retry("archive_unavailable"),
        }
    }
    if d.identity().unwrap_or_default() != job.identity {
        return Receipt::refused("target_changed");
    }
    if *stop.borrow() {
        return Receipt::retry("interrupted");
    }
    let result = dir.join("result.json");
    // Keep the receipt and finished export on one disk for atomic publication.
    // Unpacking and repacking can use a separate quota-backed disk. The parent
    // owns the scratch directory so a killed helper doesn't strand its files.
    let staging = crate::staging_root().map(|root| root.join(".sidelight-jobs"));
    let staging = staging.as_deref().unwrap_or(dir);
    if !fs::symlink_metadata(staging).is_ok_and(|m| m.is_dir()) {
        return Receipt::retry("no_space");
    }
    let mut scratch = tempfile::Builder::new();
    scratch.prefix(".signing-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        scratch.permissions(fs::Permissions::from_mode(0o700));
    }
    let Ok(scratch) = scratch.tempdir_in(staging) else {
        return Receipt::retry("no_space");
    };
    let mut helper = crate::helper();
    if let Some(mounted) = &mounted {
        helper.env("SIDELIGHT_MOUNTED_ASSETS_DIR", mounted.path());
    }
    let Ok(mut child) = helper
        .arg("execute")
        .arg(&d.dir)
        .arg(dir.join("request.json"))
        .arg(&ipa)
        .arg(&result)
        .env("TMPDIR", scratch.path())
        .env("SIDELIGHT_TEAM_ID", &job.signing_team)
        .env("SIDELIGHT_DEVICE_PLATFORM", &d.platform)
        .env("SIDELIGHT_DEVICE_ADDRESS", &d.address)
        .env("SIDELIGHT_ASSETS_DIR", s.state.join("assets"))
        .spawn()
    else {
        return Receipt::retry("worker_unavailable");
    };
    let exit = tokio::select! {
        status=child.wait()=>Some(status),
        _=stop.changed()=>None,
        _=tokio::time::sleep(Duration::from_secs(32*60))=>None
    };
    if exit.is_none() {
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            // SAFETY: this process owns the child and has not reaped it yet.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
        if timeout(Duration::from_secs(25), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }
    // A graceful interruption can still leave a verified result. Trust a
    // complete, validated receipt even if the wait observed cancellation.
    let Ok(bytes) = fs::read(result) else {
        return Receipt::uncertain("worker_interrupted");
    };
    let Ok(receipt) = serde_json::from_slice::<Receipt>(&bytes) else {
        return Receipt::uncertain("receipt_invalid");
    };
    let receipt = receipt.checked(job);
    if job.action == "export" && receipt.status == "succeeded" {
        let signed = dir.join("signed.ipa");
        let dest = s.scratch.join("exports").join(format!("{}.ipa", job.id));
        if !fs::symlink_metadata(&signed).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
            || fs::rename(signed, dest).is_err()
        {
            return Receipt::uncertain("receipt_invalid");
        }
    }
    receipt
}
