use super::*;
use crate::devices::Device;
use dispatch::Receipt;

impl Installation {
    pub(super) fn matches(&self, d: &Device) -> bool {
        if self.identity.is_empty() {
            // Only a migrated slot with a matching old pairing and team may adopt a legacy record.
            d.legacy_id().as_deref() == Some(&self.device_id)
        } else {
            d.id == self.device_id && d.identity().as_deref() == Some(&self.identity)
        }
    }
    pub(super) fn schedule(&mut self, now: DateTime<Utc>) {
        self.next_refresh_at = None;
        if let Some(end) = self.expires_at
            && self.auto_refresh
            && self.attention.is_none()
        {
            let advance = TimeDelta::hours(48).min((end - now) / 3);
            self.next_refresh_at = Some((end - advance).max(now + TimeDelta::minutes(5)));
        }
    }
    fn automatic_job(&self, d: &Device, update: Option<String>, now: DateTime<Utc>) -> Job {
        Job {
            id: crate::random_id(),
            action: if update.is_some() {
                "update"
            } else {
                "refresh"
            }
            .into(),
            device_id: d.id.clone(),
            app_id: update.unwrap_or_else(|| self.app_id.clone()),
            bundle_id: self.bundle_id.clone(),
            created_at: now,
            status: "queued".into(),
            code: None,
            signing_team: self.signing_team.clone(),
            identity: d.identity().unwrap_or_default(),
            options: self.options.clone(),
            auto_refresh: self.auto_refresh,
            automatic: true,
            confirm_replace: false,
            confirm_share_key: false,
            export_until: None,
        }
    }
}

impl Ledger {
    pub(super) fn finish(&mut self, mut r: Receipt, now: DateTime<Utc>) {
        let Some(job) = self.operations.first() else {
            return;
        };
        let idx = self.index(&job.device_id, &job.bundle_id);
        let job = &mut self.operations[0];
        job.confirm_share_key = false;
        job.confirm_replace = false;
        if r.status == "succeeded" && job.action != "export" {
            if let Some(i) = idx {
                let prior = &self.installations[i];
                if r.installed_bundle_id != prior.installed_bundle_id {
                    r = Receipt::uncertain("receipt_invalid");
                } else if job.action == "refresh" && r.expires_at <= prior.expires_at {
                    r = Receipt::failure("needs_attention", "expiry_unchanged");
                }
            }
            if let Some((_, other)) =
                self.installations
                    .iter_mut()
                    .enumerate()
                    .find(|(n, other)| {
                        Some(*n) != idx
                            && other.device_id == job.device_id
                            && other
                                .installed_bundle_id
                                .eq_ignore_ascii_case(&r.installed_bundle_id)
                    })
            {
                other.attention = Some("app_conflict".into());
                other.next_refresh_at = None;
                other.pending_update = None;
                r = Receipt::uncertain("app_conflict");
            }
        }
        job.status = if r.status == "retry" {
            "needs_attention".to_string()
        } else {
            r.status.clone()
        };
        job.code = Some(r.code.clone());
        if job.action == "export" {
            if r.status == "succeeded" {
                job.export_until = Some(now + TimeDelta::minutes(15))
            }
            return;
        }
        if r.status == "succeeded" {
            let prior = idx.map(|i| &self.installations[i]);
            let pending = prior
                .and_then(|i| i.pending_update.clone())
                .filter(|p| job.action == "refresh" || job.automatic && p.app_id != job.app_id);
            let mut item = Installation {
                device_id: job.device_id.clone(),
                app_id: job.app_id.clone(),
                bundle_id: job.bundle_id.clone(),
                generation: prior
                    .map(|i| i.generation.clone())
                    .unwrap_or_else(crate::random_id),
                signing_team: job.signing_team.clone(),
                installed_bundle_id: r.installed_bundle_id,
                identity: job.identity.clone(),
                expires_at: r.expires_at,
                options: job.options.clone(),
                pending_update: pending,
                auto_refresh: job.auto_refresh,
                attention: None,
                next_refresh_at: None,
            };
            item.schedule(now);
            if let Some(i) = idx {
                self.installations[i] = item
            } else {
                self.installations.push(item)
            }
            return;
        }
        let Some(i) = idx else { return };
        let prior = &mut self.installations[i];
        let safe = r.status == "retry"
            || r.status == "needs_attention"
                && matches!(
                    r.code.as_str(),
                    "target_changed" | "worker_unavailable" | "expiry_unchanged"
                );
        if r.status == "uncertain" {
            prior.pending_update = None;
            prior.attention = Some(r.code);
            prior.next_refresh_at = None;
        } else if job.action == "update" {
            if job.automatic {
                if let Some(p) = prior
                    .pending_update
                    .as_mut()
                    .filter(|p| p.app_id == job.app_id)
                {
                    p.after = now + TimeDelta::minutes(30);
                    p.skipped = !safe;
                }
            } else if !safe
                && let Some(p) = prior
                    .pending_update
                    .as_mut()
                    .filter(|p| p.app_id == job.app_id)
            {
                // Keep the source release as the predecessor of the next one.
                // A rejected manual attempt cannot clear the source binding.
                p.skipped = true;
            }
        } else if job.action == "refresh" {
            prior.attention = Some(r.code.clone());
            prior.next_refresh_at = None;
            if safe && prior.auto_refresh {
                let remaining = prior.expires_at.unwrap_or(now) - now;
                let mut delay = if remaining <= TimeDelta::zero() {
                    TimeDelta::hours(6)
                } else {
                    (remaining / 4).clamp(TimeDelta::minutes(5), TimeDelta::hours(1))
                };
                if r.code == "expiry_unchanged" {
                    delay = delay.max(remaining - TimeDelta::hours(48))
                }
                prior.next_refresh_at = Some(now + delay);
            }
        }
    }
}

impl Ledger {
    /// The last job had a new certificate made, so the team's apps signed with the one before are due.
    pub(super) fn sign_again(&mut self, now: DateTime<Utc>) {
        let job = &self.operations[0];
        let signed = job.status == "succeeded" && job.action != "export";
        for i in &mut self.installations {
            let just_signed =
                signed && i.device_id == job.device_id && i.bundle_id == job.bundle_id;
            if i.signing_team == job.signing_team
                && by_account(&i.options)
                && !just_signed
                && let Some(at) = &mut i.next_refresh_at
            {
                *at = now.min(*at);
            }
        }
    }
}

pub async fn source_device(
    s: &AppState,
    generation: &str,
    app_id: &str,
) -> Result<Option<String>, ()> {
    let l = load(s).map_err(|_| ())?;
    let mut eligible = l.installations.iter().filter(|i| {
        if generation.is_empty() {
            i.app_id == app_id
        } else {
            i.generation == generation
                && (i.app_id == app_id
                    || i.pending_update
                        .as_ref()
                        .is_some_and(|p| p.app_id == app_id))
        }
    });
    let Some(first) = eligible.next() else {
        return Ok(None);
    };
    Ok(eligible.next().is_none().then(|| first.device_id.clone()))
}

pub async fn enable(s: &AppState, device_id: &str, app_id: &str) -> Result<String, String> {
    let _guard = s.gate.lock().await;
    let mut l = load(s).map_err(|_| "storage_unavailable")?;
    if l.active() {
        return Err("busy".into());
    }
    let d = devices::resolve(s, device_id).map_err(|_| "device_unavailable")?;
    let item = l
        .installations
        .iter_mut()
        .find(|i| i.app_id == app_id && i.device_id == device_id)
        .ok_or("app_missing")?;
    if !item.matches(&d)
        || !d.reason().is_empty()
        || item.attention.is_some()
        || item.options["shareKey"] == true
    {
        return Err("app_conflict".into());
    }
    if item.generation.is_empty() {
        item.generation = crate::random_id();
    }
    let key = item.generation.clone();
    l.save(s).map_err(|_| "storage_unavailable")?;
    Ok(key)
}

pub async fn upgrade(
    s: &AppState,
    device_id: &str,
    generation: &str,
    current_id: &str,
    next_id: &str,
) -> Result<String, String> {
    if generation.is_empty() || current_id == next_id {
        return Err("app_conflict".into());
    }
    // What can't be read for a moment isn't a change of the owner's.
    if !devices::available(s) || !s.catalog.ready().await {
        return Err("storage_unavailable".into());
    }
    let _guard = s.gate.lock().await;
    let mut l = load(s).map_err(|_| "storage_unavailable")?;
    let busy = l.active() || s.worker.available_permits() == 0;
    let item = l
        .installations
        .iter_mut()
        .find(|i| {
            i.device_id == device_id
                && i.generation == generation
                && (i.app_id == current_id
                    || i.pending_update
                        .as_ref()
                        .is_some_and(|p| p.app_id == current_id || p.app_id == next_id))
        })
        .ok_or("app_missing")?;
    let d = devices::resolve(s, device_id).map_err(|_| "device_unavailable")?;
    if !item.matches(&d)
        || item.attention.is_some() && item.next_refresh_at.is_none()
        || item.options["shareKey"] == true
        || s.catalog
            .get(next_id)
            .await
            .map_err(|_| "app_missing")?
            .bundle_id
            != item.bundle_id
    {
        return Err("app_conflict".into());
    }
    let waiting = busy || !d.reason().is_empty() || item.attention.is_some();
    // The source mutation commits its binding after this function returns.
    // The scheduler always reads back that binding before claiming a job.
    item.pending_update = Some(Pending {
        app_id: next_id.into(),
        after: Utc::now(),
        skipped: false,
    });
    l.save(s).map_err(|_| "storage_unavailable")?;
    Ok(if waiting {
        "update_waiting"
    } else {
        "update_queued"
    }
    .into())
}

// Never await the sources lock under gate. Re-read and compare the exact
// generation and release after taking gate, as an owner may have intervened.
pub(super) async fn schedule(s: &AppState) -> Result<()> {
    let now = Utc::now();
    let l = load(s)?;
    if l.active() {
        return Ok(());
    }
    let mut bindings = Vec::new();
    for i in l.installations {
        if let Some(p) = i.pending_update
            && p.after <= now
        {
            let agreed = crate::sources::agreed(s, &i.device_id, &i.generation).await;
            bindings.push((i.device_id, i.generation, p.app_id, agreed));
        }
    }
    let _guard = s.gate.lock().await;
    let mut l = load(s)?;
    if l.active() {
        return Ok(());
    }
    let mut dirty = false;
    let mut next = None;
    for i in &mut l.installations {
        let mut update = None;
        let clear = i.attention.is_none()
            || i.attention.as_deref() == Some("target_changed") && i.next_refresh_at.is_none();
        if let Some(p) = i.pending_update.as_mut()
            && let Some((_, _, id, agreed)) = bindings
                .iter()
                .find(|(d, g, a, _)| d == &i.device_id && g == &i.generation && a == &p.app_id)
        {
            if let Ok(agreed) = agreed
                && agreed.as_ref() != Some(id)
            {
                // None is left, or a source check that couldn't be saved went back to another release.
                let back = agreed.clone().filter(|app| *app != i.app_id);
                i.pending_update = back.map(|app_id| Pending {
                    app_id,
                    after: now,
                    skipped: false,
                });
                dirty = true;
            } else if p.skipped || !clear {
                // It can't go yet. Its consent needn't be read again at every tick.
                p.after = now + TimeDelta::minutes(5);
                dirty = true;
            } else if agreed.is_ok() && p.after <= now {
                update = Some(id.clone())
            }
        }
        let refresh = i.auto_refresh && i.next_refresh_at.is_some_and(|at| at <= now);
        if !refresh && update.is_none() {
            continue;
        }
        let device = devices::resolve(s, &i.device_id);
        let Some(d) = device.ok().filter(|d| i.matches(d)) else {
            if i.attention.as_deref() != Some("target_changed") {
                i.attention = Some("target_changed".into());
                dirty = true;
            }
            continue;
        };
        if !d.reason().is_empty() {
            continue;
        }
        if refresh {
            next = Some(i.automatic_job(&d, None, now));
            break;
        }
        if next.is_none() {
            next = Some(i.automatic_job(&d, update, now));
        }
    }
    if let Some(op) = next {
        l.queue(op);
        dirty = true
    }
    if dirty {
        l.save(s)?
    }
    Ok(())
}
