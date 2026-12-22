//! GTK's turn on the window's thread, where it was started: its events (an X11 tray's icon and menu, its own file
//! picker) are run between the window's own. A turn is asked for only when GTK has something to do, as every message
//! to the window draws it again.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gtk::glib::translate::ToGlibPtr as _;
use gtk::glib::{MainContext, ffi};

/// What GTK waits for since its last turn: something on its links, or its next timer.
struct Waiting {
    links: Vec<ffi::GPollFD>,
    timer: Option<Instant>,
}

/// None while a turn is asked for and not yet taken.
static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

/// Runs all GTK has to do now, on its own thread. Also after using GTK outside its turn, which can leave events
/// already read from its links.
pub(crate) fn take() {
    let gtk = MainContext::default();
    while gtk.iteration(false) {}
    let (mut links, mut wait) = (Vec::new(), -1);
    // SAFETY: the context is this thread's for good (`gtk::init`), and is told how many links there is room for.
    unsafe {
        let gtk = gtk.to_glib_none().0;
        ffi::g_main_context_prepare(gtk, std::ptr::null_mut());
        loop {
            let room = links.len();
            let count = ffi::g_main_context_query(
                gtk,
                i32::MAX,
                &mut wait,
                links.as_mut_ptr(),
                room as i32,
            ) as usize;
            links.resize_with(count, || std::mem::zeroed());
            if count <= room {
                break;
            }
        }
        // Ends what preparing began: on Wayland GTK holds a read of its link open until then, and a wait for the
        // desktop's answer in between would never end. The links have nothing noted, so nothing is read here.
        if ffi::g_main_context_check(gtk, i32::MAX, links.as_mut_ptr(), links.len() as i32) != 0 {
            wait = 0;
        }
    }
    let timer = u64::try_from(wait)
        .ok()
        .map(|wait| Instant::now() + Duration::from_millis(wait));
    *WAITING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Waiting { links, timer });
}

/// Whether GTK has something to do: told once, until its turn is taken. From any thread.
pub(crate) fn waits() -> bool {
    let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(Waiting { links, timer }) = waiting.as_mut() else {
        return false;
    };
    let due = timer.is_some_and(|timer| timer <= Instant::now());
    // SAFETY: looks at the links in `links` without waiting; one closed since counts as something to do.
    let ready = due || unsafe { ffi::g_poll(links.as_mut_ptr(), links.len() as u32, 0) } > 0;
    if ready {
        *waiting = None;
    }
    ready
}
