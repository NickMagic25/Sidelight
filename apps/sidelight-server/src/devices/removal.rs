//! The registry is also the removal journal. A marked ID cannot be used
//! for new work. All cleanup steps are idempotent across /data and /state.
use super::{Slot, device, registry};
use crate::{
    AppState, Shared, busy, lock_volume, ops, private_dir, problem, sources, storage_error,
    unsaved, write_json,
};
use anyhow::{Result, ensure};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use std::fs::{self, File};

#[cfg(test)]
mod tests;

/// The standalone enrollment commands use the same lock as the worker.
/// Check the parent as well so a link cannot redirect cleanup elsewhere.
fn lock(s: &AppState, slot: &Slot) -> Result<File> {
    if !slot.original() {
        private_dir(&s.state.join("devices"))?;
    }
    let dir = device(s, slot.clone()).dir;
    private_dir(&dir)?;
    lock_volume(&dir, "execute.lock")
}

fn forget_pairing(s: &AppState, slot: &Slot) -> Result<()> {
    let d = device(s, slot.clone());
    if !slot.original() {
        fs::remove_dir_all(&d.dir)?;
        File::open(s.state.join("devices"))?.sync_all()?;
        return Ok(());
    }

    // Images and volume initializers can recreate the legacy directory.
    // Reserve it explicitly so a terminal receiver cannot silently pair a
    // device with a slot that no longer exists. Keep its lock until done.
    write_json(&d.dir.join(".removed"), &true)?;
    for entry in fs::read_dir(&d.dir)? {
        let entry = entry?;
        if entry.file_name() == "execute.lock" || entry.file_name() == ".removed" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    File::open(&d.dir)?.sync_all()?;
    match fs::remove_file(&d.address_path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => (),
    }
    File::open(&s.state)?.sync_all()?;
    Ok(())
}

fn finish(s: &AppState, mut all: Vec<Slot>, index: usize) -> Result<()> {
    let slot = &all[index];
    ensure!(slot.removing, "missing device removal marker");
    // Old sources refer to the installation generation in the ledger.
    sources::remove_device(s, &slot.id)?;
    ops::remove_device(s, &slot.id)?;
    forget_pairing(s, slot)?;
    all.remove(index);
    write_json(&s.state.join("devices.json"), &all)
}

/// Startup only, after the operation ledger is available and before any
/// scheduler, enrollment or HTTP activity.
pub(crate) fn recover(s: &AppState) -> Result<()> {
    let all = registry(&s.state)?;
    if let Some(index) = all.iter().position(|item| item.removing) {
        let _lock = lock(s, &all[index])?;
        finish(s, all, index)?;
    }
    Ok(())
}

pub(super) async fn remove(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    // Source updates take the scheduler gate in this order too. Never wait
    // for a worker holding a permit while it waits on the gate.
    let _sources = sources::lock_for_removal(&s).await;
    let _gate = s.gate.lock().await;
    let Ok(mut all) = registry(&s.state) else {
        return storage_error();
    };
    let Some(index) = all.iter().position(|slot| slot.id == id) else {
        return problem(404, "device_not_found", "This device isn't on the server.");
    };
    let Ok(_worker) = s.worker.try_acquire() else {
        return busy();
    };
    match ops::check_removal(&s) {
        Ok(true) => (),
        Ok(false) => return busy(),
        Err(_) => return storage_error(),
    }
    if !all[index].removing && all.iter().any(|slot| slot.removing) {
        return storage_error();
    }
    let _device = match lock(&s, &all[index]) {
        Ok(held) => held,
        Err(e)
            if matches!(
                e.downcast_ref::<fs::TryLockError>(),
                Some(fs::TryLockError::WouldBlock)
            ) =>
        {
            return busy();
        }
        Err(e) => return unsaved(e),
    };
    if !all[index].removing {
        if sources::check_removal(&s).is_err() {
            return storage_error();
        }
        all[index].removing = true;
        if let Err(e) = write_json(&s.state.join("devices.json"), &all) {
            return unsaved(e);
        }
    }
    let dir = device(&s, all[index].clone()).dir;
    if let Err(e) = finish(&s, all, index) {
        return unsaved(e);
    }
    s.control.forget_setup(&dir).await;
    StatusCode::NO_CONTENT.into_response()
}
