//! Windows' file box, answered as it closes. `Show` itself can return 6 seconds after the box has gone: Windows waits
//! there for the threads Explorer's add-ins (cloud drives, Cast to Device) started in the box. So the box runs on a
//! thread of its own, left to finish by itself, and its answer is sent when its window goes.
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{
    E_FAIL, E_NOINTERFACE, E_NOTIMPL, HWND, LPARAM, LRESULT, S_OK, WPARAM,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;

use super::super::utils::init_com;
use super::com::{window_of, Result};
use super::dialog_ffi::IDialog;
use crate::FileDialog;

type Paths = Result<Vec<PathBuf>>;
pub type Build = fn(&FileDialog) -> Result<IDialog>;

/// Shows the box `build` makes from `opt` and gives what `read` finds chosen in it, or an error if it was cancelled.
/// A box with a parent window is waited for as before: the parent's own thread has to answer it.
pub fn answer(opt: FileDialog, build: Build, read: fn(&IDialog) -> Paths) -> Paths {
    if opt.parent.is_some() {
        return init_com(|| {
            let dialog = build(&opt)?;
            dialog.show()?;
            read(&dialog)
        })?;
    }
    let (send, answer) = channel();
    std::thread::spawn(move || {
        let returned = send.clone();
        let shown = init_com(|| {
            let dialog = build(&opt)?;
            let watch = Watch {
                events: &EVENTS,
                dialog: &dialog,
                read,
                chosen: RefCell::new(None),
                watched: Cell::new(false),
                send,
            };
            let kept = dialog.advise((&watch as *const Watch).cast_mut().cast());
            let shown = dialog.show();
            if let Ok(cookie) = kept {
                dialog.unadvise(cookie);
            }
            shown.and_then(|()| read(&dialog))
        });
        // Heard only where the box's window was never seen to go.
        let _ = returned.send(shown.and_then(|chosen| chosen));
    });
    answer.recv().unwrap_or(Err(E_FAIL))
}

/// Told by the box what happens in it (`IFileDialogEvents`). It outlives the box, so it isn't counted.
#[repr(C)]
struct Watch {
    events: *const Events,
    dialog: *const IDialog,
    read: fn(&IDialog) -> Paths,
    chosen: RefCell<Option<Paths>>,
    watched: Cell<bool>,
    send: Sender<Paths>,
}

type Told = unsafe extern "system" fn(*const Watch, *mut c_void) -> HRESULT;
type Asked = unsafe extern "system" fn(*const Watch, *mut c_void, *mut c_void, *mut i32) -> HRESULT;

/// <https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifiledialogevents>
#[repr(C)]
struct Events {
    query: unsafe extern "system" fn(*const Watch, *const GUID, *mut *const Watch) -> HRESULT,
    add_ref: unsafe extern "system" fn(*const Watch) -> u32,
    release: unsafe extern "system" fn(*const Watch) -> u32,
    on_file_ok: Told,
    on_folder_changing:
        unsafe extern "system" fn(*const Watch, *mut c_void, *mut c_void) -> HRESULT,
    on_folder_change: Told,
    on_selection_change: Told,
    on_share_violation: Asked,
    on_type_change: Told,
    on_overwrite: Asked,
}

static EVENTS: Events = Events {
    query,
    add_ref: counted,
    release: counted,
    on_file_ok,
    on_folder_changing,
    on_folder_change: on_shown,
    on_selection_change: on_shown,
    on_share_violation: on_asked,
    on_type_change: on_shown,
    on_overwrite: on_asked,
};

unsafe extern "system" fn query(
    this: *const Watch,
    id: *const GUID,
    out: *mut *const Watch,
) -> HRESULT {
    const UNKNOWN: u128 = 0x00000000_0000_0000_c000_000000000046;
    const FILE_DIALOG_EVENTS: u128 = 0x973510db_7d7f_452b_8975_74a85828d354;
    let parts = |g: &GUID| (g.data1, g.data2, g.data3, g.data4);
    let known = [UNKNOWN, FILE_DIALOG_EVENTS]
        .iter()
        .any(|&ours| parts(&GUID::from_u128(ours)) == parts(&*id));
    *out = if known { this } else { std::ptr::null() };
    if known {
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn counted(_: *const Watch) -> u32 {
    1
}

unsafe extern "system" fn on_file_ok(this: *const Watch, _: *mut c_void) -> HRESULT {
    let watch = &*this;
    *watch.chosen.borrow_mut() = Some((watch.read)(&*watch.dialog));
    S_OK
}

unsafe extern "system" fn on_folder_changing(
    _: *const Watch,
    _: *mut c_void,
    _: *mut c_void,
) -> HRESULT {
    S_OK
}

/// The box's window is there from its first folder on: watched from then until it goes.
unsafe extern "system" fn on_shown(this: *const Watch, dialog: *mut c_void) -> HRESULT {
    let watch = &*this;
    if !watch.watched.get() {
        if let Some(window) = window_of(dialog) {
            watch
                .watched
                .set(SetWindowSubclass(window, Some(until_gone), 1, this as usize) != 0);
        }
    }
    S_OK
}

/// A file in use, or one to replace: left to Windows' own question.
unsafe extern "system" fn on_asked(
    _: *const Watch,
    _: *mut c_void,
    _: *mut c_void,
    _: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn until_gone(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    watch: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        let watch = &*(watch as *const Watch);
        let _ = watch.send.send(watch.chosen.take().unwrap_or(Err(E_FAIL)));
    }
    DefSubclassProc(window, message, w, l)
}
