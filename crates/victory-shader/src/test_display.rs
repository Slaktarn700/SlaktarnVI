//! Tests only: one X display kept open for the life of the test process.
//!
//! Under Wine every thread that uses the graphics driver opens an X display
//! of its own and closes it when it ends. libXi keeps one global object for
//! all displays and destroys it, without a lock, when the last one closes; a
//! thread that opens its display at that moment writes through what is no
//! longer there (a freeze with libX11's lock held, or a broken heap). Tests
//! run on many short threads; the title has a window thread that keeps a
//! display. Here a thread that owns a hidden top-level window (a message-only
//! one gets no display) keeps one too.
//!
//! Started by an initialiser of the test program: those of a program run on
//! its main thread after the loader is done (no loader lock is held, so the
//! new thread can start), and before any test. So no test has to ask for it.
//! The initialiser waits until the window is there: the first display is
//! opened by one thread alone.
//!
//! `VICTORY_TEST_NO_DISPLAY=1`: not kept (to see what it is for).

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn GetMessageW(message: *mut [u64; 6], window: *mut c_void, first: u32, last: u32) -> i32;
    fn DispatchMessageW(message: *const [u64; 6]) -> isize;
    fn IsWindow(window: *mut c_void) -> i32;
    fn GetPropW(window: *mut c_void, name: *const u16) -> *mut c_void;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(security: *mut c_void, manual: i32, set: i32, name: *const u16) -> *mut c_void;
    fn SetEvent(event: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
    fn CreateThread(
        security: *mut c_void,
        stack: usize,
        start: extern "system" fn(*mut c_void) -> u32,
        argument: *mut c_void,
        flags: u32,
        id: *mut u32,
    ) -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetEnvironmentVariableW(name: *const u16, value: *mut u16, length: u32) -> u32;
}

/// The window; 0 before it is there, 1 if there is none.
static WINDOW: AtomicUsize = AtomicUsize::new(0);

#[used]
#[unsafe(link_section = ".CRT$XCU")]
static START: extern "C" fn() = start;

/// Whether the display is not to be kept.
fn off() -> bool {
    let name = wide(b"VICTORY_TEST_NO_DISPLAY\0");
    let mut value = [0u16; 4];
    // SAFETY: plain query.
    unsafe { GetEnvironmentVariableW(name.as_ptr(), value.as_mut_ptr(), 4) == 1 && value[0] == u16::from(b'1') }
}

extern "C" fn start() {
    if off() {
        return;
    }
    // SAFETY: plain calls; the event outlives the thread's use of it (the
    // thread sets it once, and it is closed only when it was set).
    unsafe {
        let ready = CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
        let thread = CreateThread(std::ptr::null_mut(), 0, keep, ready, 0, std::ptr::null_mut());
        if thread.is_null() {
            return;
        }
        CloseHandle(thread);
        if WaitForSingleObject(ready, 20_000) == 0 {
            CloseHandle(ready);
        }
    }
}

/// ASCII text as UTF-16 (it ends with a zero).
fn wide<const N: usize>(text: &[u8; N]) -> [u16; N] {
    text.map(u16::from)
}

extern "system" fn keep(ready: *mut c_void) -> u32 {
    const POPUP: u32 = 0x8000_0000;
    let class = wide(b"STATIC\0");
    let null = std::ptr::null_mut::<c_void>();
    let mut message = [0u64; 6];
    // SAFETY: a window of a system class, its messages taken by the thread
    // that made it (`message` is as large as a MSG). Never destroyed.
    unsafe {
        let window = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), POPUP, 0, 0, 1, 1, null, null, null, null);
        WINDOW.store((window as usize).max(1), Ordering::Release);
        SetEvent(ready);
        loop {
            if GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            } else {
                // No more messages: the display stays all the same.
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
    }
}

/// The window is there when the first test runs, and stays; under Wine with
/// an X display it has its X window, so its thread's display is open.
#[test]
fn a_display_is_kept_while_tests_run() {
    if off() {
        return;
    }
    let window = WINDOW.load(Ordering::Acquire);
    assert!(window != 0, "the thread did not start, or not before the tests");
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        return;
    }
    assert!(window != 1, "the window could not be made");
    let name = wide(b"__wine_x11_whole_window\0");
    // SAFETY: plain queries.
    unsafe {
        assert!(IsWindow(window as *mut c_void) != 0);
        assert!(!GetPropW(window as *mut c_void, name.as_ptr()).is_null(), "no X window: no display is open");
    }
}
