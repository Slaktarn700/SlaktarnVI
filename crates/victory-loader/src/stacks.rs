//! Where every thread is: `VICTORY_STACKS=<seconds>[,<seconds>...]` prints
//! each thread's unwound stack as `module+rva` that many seconds after
//! [`dump_stacks_on_schedule`], to find what a title waits on.

use std::ffi::c_void;
use std::fmt::Write as _;

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationThread, ThreadBasicInformation, ThreadQuerySetWin32StartAddress,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, GetThreadId, ResumeThread, Sleep,
    SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME, TerminateProcess, WaitOnAddress,
    WakeByAddressAll,
};

use crate::crash::{MAX_FRAMES, locate_into, unwind_into_guarded};

/// Reads `VICTORY_STACKS` and, if set, starts a thread that prints every
/// thread's stack at each listed time (seconds from now).
pub fn dump_stacks_on_schedule() {
    let Ok(list) = std::env::var("VICTORY_STACKS") else {
        return;
    };
    let times = schedule(&list);
    let start = std::time::Instant::now();
    std::thread::spawn(move || {
        for at in times {
            std::thread::sleep(at.saturating_sub(start.elapsed()));
            dump_stacks();
        }
    });
}

/// The times in a `VICTORY_STACKS` list (seconds, comma-separated), in
/// order. Negative times are now; times no `Duration` holds (`inf`, `NaN`,
/// `1e20`) are left out instead of panicking the dump thread.
fn schedule(list: &str) -> Vec<std::time::Duration> {
    let mut times: Vec<_> = list
        .split(',')
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .filter(|t| !t.is_nan())
        .filter_map(|t| std::time::Duration::try_from_secs_f64(t.max(0.0)).ok())
        .collect();
    times.sort();
    times
}

/// `THREAD_BASIC_INFORMATION` (ntddk).
#[repr(C)]
struct BasicInfo {
    exit_status: i32,
    teb: *const usize,
    client_id: [usize; 2],
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

/// `GetThreadContext` wants a 16-byte aligned context.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// The ids of this process's threads but the caller's and [`watch`]'s.
pub(crate) fn other_threads() -> Vec<u32> {
    // SAFETY: plain queries and a snapshot of this process's threads.
    let (me, process, snapshot) = unsafe {
        (
            GetCurrentThreadId(),
            GetCurrentProcessId(),
            CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0),
        )
    };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut ids = Vec::new();
    let watch = WATCH_ID.load(Ordering::Acquire);
    // SAFETY: zeroed is a valid THREADENTRY32; its size is set before use.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    // SAFETY: `snapshot` is open; `entry` is sized.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == process && entry.th32ThreadID != me && entry.th32ThreadID != watch {
            ids.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: we opened it.
    unsafe { CloseHandle(snapshot) };
    ids
}

/// Starts the threads the dump needs, at the process's start: a thread made
/// later needs the loader's lock to begin, which a stuck thread may hold for
/// good (then nothing ended a walk that waits, and the process froze).
pub(crate) fn prepare() {
    start_watch();
    WALKER.start();
}

/// Prints every other thread's stack to stderr. Each thread is suspended
/// only while its context is read and unwound into a buffer allocated
/// beforehand (it may hold the heap lock). Walked by a thread of its own,
/// which is given up after [`LIMIT_MS`]: whether the dump ended.
pub fn dump_stacks() -> bool {
    start_watch();
    WALKER.dump(LIMIT_MS)
}

/// [`dump_stacks`] for a process about to end from a crash with `code`, once.
/// One that does not end is not left standing, the process ends here; so it
/// does when the loader's lock is held by another thread for good, as what
/// follows (the title's filter, the system's handler, `ExitProcess`) needs it.
pub(crate) fn dump_or_end(code: u32) {
    // (The walker itself crashed: nobody is left to walk.)
    if WALKER.id.load(Ordering::Acquire) == current() {
        end(code);
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        start_watch();
        dump_or_end_by(&WALKER, LIMIT_MS, code);
    });
}

fn dump_or_end_by(walker: &'static Walker, limit: u64, code: u32) {
    // The watch ends the process where this thread cannot: what is said
    // below may wait too (standard error may be a full pipe).
    END_CODE.store(code, Ordering::Release);
    END_AT.store(ticks() + limit + GRACE_MS, Ordering::Release);
    // This thread may hold the loader's lock itself (a crash in a DLL's
    // start): it keeps it through the dump and the walker need not take it.
    // (Not where the walker has yet to begin: that takes the lock.)
    let mut lock = if walker.id.load(Ordering::Acquire) != 0 { LoaderLock::take(LOCK_MS) } else { None };
    walker.lent.store(lock.is_some(), Ordering::Release);
    let dumped = walker.dump(limit);
    walker.lent.store(false, Ordering::Release);
    if lock.is_none() {
        lock = LoaderLock::take(LOCK_MS);
    }
    if !dumped || lock.is_none() {
        end(code);
    }
    END_AT.store(0, Ordering::Release);
}

/// Ends the process past everything that takes the loader's lock.
fn end(code: u32) {
    // (The line may wait: see above.)
    END_CODE.store(code, Ordering::Release);
    let _ = END_AT.compare_exchange(0, ticks() + GRACE_MS, Ordering::AcqRel, Ordering::Acquire);
    line(format_args!("VIctory: the process ends here ({code:#x})"));
    // SAFETY: ends this process.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
}

/// How long a dump may take. Reading a suspended thread's context can wait
/// for good under Wine (the thread has to answer a signal), and letting the
/// thread go does not end that wait.
const LIMIT_MS: u64 = 20_000;
/// How long after that limit the watch ends the process itself.
const GRACE_MS: u64 = 4000;
/// When the watch ends the process (`GetTickCount64`; 0: it does not), and
/// with what code.
static END_AT: AtomicU64 = AtomicU64::new(0);
static END_CODE: AtomicU32 = AtomicU32::new(0);

/// The thread that walks.
static WALKER: Walker = Walker::new(dump);

/// A thread that dumps stacks when asked. The asking side takes no lock and
/// allocates nothing (it may be a thread that crashed, or one that holds
/// any lock), and neither does the walk: it has its buffers from the start
/// and writes past standard error's lock.
struct Walker {
    dump: fn(&Walker, &mut Vec<u64>),
    started: AtomicBool,
    /// It is no more (its thread could not be made, or panicked).
    dead: AtomicBool,
    /// Its id, and that of the thread that asked (not walked).
    id: AtomicU32,
    asker: AtomicU32,
    /// The asker holds the loader's lock until the dump has ended.
    lent: AtomicBool,
    /// Dumps asked for and ended.
    asked: AtomicU64,
    ended: AtomicU64,
    /// The thread being walked, 0 if none.
    at: AtomicU32,
}

/// Marks a walker whose thread ends.
struct Dies(&'static Walker);

impl Drop for Dies {
    fn drop(&mut self) {
        self.0.dead.store(true, Ordering::Release);
    }
}

impl Walker {
    const fn new(dump: fn(&Walker, &mut Vec<u64>)) -> Walker {
        Walker {
            dump,
            started: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            id: AtomicU32::new(0),
            asker: AtomicU32::new(0),
            lent: AtomicBool::new(false),
            asked: AtomicU64::new(0),
            ended: AtomicU64::new(0),
            at: AtomicU32::new(0),
        }
    }

    fn start(&'static self) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let serve = move || {
            let _dies = Dies(self);
            crate::guarded::install();
            let mut frames = Vec::with_capacity(MAX_FRAMES);
            self.id.store(current(), Ordering::Release);
            loop {
                let asked = self.asked.load(Ordering::Acquire);
                if asked != self.ended.load(Ordering::Acquire) {
                    (self.dump)(self, &mut frames);
                    self.at.store(0, Ordering::Release);
                    self.ended.store(asked, Ordering::Release);
                }
                // (A wake may be lost at the start: looked at again.)
                // SAFETY: waits on our own number.
                unsafe { WaitOnAddress(self.asked.as_ptr().cast(), (&raw const asked).cast(), 8, 1000) };
            }
        };
        if std::thread::Builder::new().name("stack walker".into()).spawn(serve).is_err() {
            self.dead.store(true, Ordering::Release);
        }
    }

    /// Whether a dump begun after this call ended within `limit`
    /// milliseconds (one under way is waited for first).
    fn dump(&'static self, limit: u64) -> bool {
        // (Where nothing prepared it; its start may wait for the loader's
        // lock, this thread does not.)
        self.start();
        let began = ticks();
        self.asker.store(current(), Ordering::Release);
        let ticket = self.asked.fetch_add(1, Ordering::AcqRel) + 1;
        // SAFETY: our own number.
        unsafe { WakeByAddressAll(self.asked.as_ptr().cast()) };
        while self.ended.load(Ordering::Acquire) < ticket {
            let dead = self.dead.load(Ordering::Acquire);
            if dead || ticks().saturating_sub(began) >= limit {
                let at = self.at.load(Ordering::Acquire);
                let why = if dead { " (its thread is no more)" } else { "" };
                line(format_args!(
                    "VIctory: the stack dump did not end in {limit} ms{why}: it stands at thread {at} (0: at none)"
                ));
                return false;
            }
            // SAFETY: plain sleep.
            unsafe { Sleep(5) };
        }
        true
    }
}

fn current() -> u32 {
    // SAFETY: plain query.
    unsafe { GetCurrentThreadId() }
}

fn ticks() -> u64 {
    // SAFETY: plain query.
    unsafe { GetTickCount64() }
}

/// A line of a report in a buffer of its own, cut where that ends.
struct Line {
    text: [u8; Line::SIZE],
    len: usize,
}

impl Line {
    const SIZE: usize = 400;

    fn new() -> Line {
        Line { text: [0; Line::SIZE], len: 0 }
    }

    /// Written to standard error in one write, past its lock. What cannot be
    /// written is lost.
    fn print(&mut self) {
        unsafe extern "system" {
            fn GetStdHandle(which: u32) -> HANDLE;
            fn WriteFile(file: HANDLE, bytes: *const u8, n: u32, done: *mut u32, overlapped: *mut c_void) -> i32;
        }
        const STANDARD_ERROR: u32 = -12i32 as u32;
        self.text[self.len] = b'\n';
        let mut done = 0;
        // SAFETY: the bytes given, to this process's own handle.
        unsafe {
            WriteFile(
                GetStdHandle(STANDARD_ERROR),
                self.text.as_ptr(),
                self.len as u32 + 1,
                &mut done,
                std::ptr::null_mut(),
            )
        };
    }
}

impl std::fmt::Write for Line {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        // (One byte is kept for the line's end.)
        let n = text.len().min(Line::SIZE - 1 - self.len);
        self.text[self.len..self.len + n].copy_from_slice(&text.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

fn line(text: std::fmt::Arguments) {
    let mut line = Line::new();
    let _ = line.write_fmt(text);
    line.print();
}

/// Calls `f` with each thread of the process, open for a walk. (No list of
/// them is made: that takes the heap's lock.)
fn each_thread(mut f: impl FnMut(HANDLE, u32)) {
    const ACCESS: u32 = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION;
    let mut last: HANDLE = std::ptr::null_mut();
    // (Bounded: threads may be made faster than they are walked.)
    for _ in 0..4096 {
        let mut next: HANDLE = std::ptr::null_mut();
        // SAFETY: opens the thread after `last`, which is still open.
        let status = unsafe { NtGetNextThread(GetCurrentProcess(), last, ACCESS, 0, 0, &mut next) };
        if !last.is_null() {
            // SAFETY: opened here.
            unsafe { CloseHandle(last) };
        }
        last = next;
        if status < 0 || next.is_null() {
            return;
        }
        // SAFETY: plain query.
        f(next, unsafe { GetThreadId(next) });
    }
    // SAFETY: opened here.
    unsafe { CloseHandle(last) };
}

/// The dump itself, on the walker's thread.
fn dump(walker: &Walker, frames: &mut Vec<u64>) {
    let asker = walker.asker.load(Ordering::Acquire);
    let (me, watch) = (current(), WATCH_ID.load(Ordering::Acquire));
    let others = |id: u32| id != me && id != watch && id != asker;
    let mut n = 0;
    each_thread(|_, id| n += usize::from(others(id)));
    line(format_args!("VIctory: stacks of {n} threads"));
    // Once the loader's lock was not to be had it is tried for without
    // waiting: some 150 threads follow.
    let mut wait = LOCK_MS;
    each_thread(|thread, id| {
        if !others(id) {
            return;
        }
        // Named before it is walked: the walk may not come back.
        walker.at.store(id, Ordering::Release);
        line(format_args!("  walks thread {id}"));
        let (whole, (priority, base, affinity)) = {
            let _one = WALKS.lock().unwrap_or_else(|e| e.into_inner());
            walk(thread, frames, wait, || walker.lent.load(Ordering::Acquire))
        };
        if !whole && wait != 0 {
            wait = 0;
            line(format_args!(
                "  the loader's lock is held and was not given back in {LOCK_MS} ms: where each thread is, alone"
            ));
        }
        let mut head = Line::new();
        let _ = write!(head, "  thread {id} \"");
        name_into(&mut head, thread);
        let _ = write!(head, "\" start ");
        let _ = locate_into(&mut head, start_of(thread));
        let _ = write!(head, " priority {priority} (base {base}) affinity {affinity:#x}");
        head.print();
        for (i, &pc) in frames.iter().enumerate() {
            let mut frame = Line::new();
            let _ = write!(frame, "    #{i:<2} ");
            let _ = locate_into(&mut frame, pc as usize);
            frame.print();
        }
    });
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn LdrLockLoaderLock(flags: u32, disposition: *mut u32, cookie: *mut usize) -> i32;
    fn LdrUnlockLoaderLock(flags: u32, cookie: usize) -> i32;
    fn NtGetNextThread(
        process: HANDLE,
        thread: HANDLE,
        access: u32,
        attributes: u32,
        flags: u32,
        next: *mut HANDLE,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
}

/// How long the loader's lock is tried for.
const LOCK_MS: u64 = 1000;

/// The loader's lock, held by this thread.
struct LoaderLock(usize);

impl LoaderLock {
    /// Takes it if it is to be had now, never waiting for its holder: a
    /// stuck thread may hold it.
    fn now() -> Option<LoaderLock> {
        // Comes back at once; the disposition says whether it was taken, the
        // status is success either way.
        const TRY_ONLY: u32 = 2;
        const TAKEN: u32 = 1;
        let (mut disposition, mut cookie) = (0u32, 0usize);
        // SAFETY: taken here, given back on this thread by `drop`.
        let status = unsafe { LdrLockLoaderLock(TRY_ONLY, &mut disposition, &mut cookie) };
        (status >= 0 && disposition == TAKEN).then_some(LoaderLock(cookie))
    }

    /// Tries for it for `ms` milliseconds.
    fn take(ms: u64) -> Option<LoaderLock> {
        let began = ticks();
        loop {
            let lock = LoaderLock::now();
            if lock.is_some() || ticks().saturating_sub(began) >= ms {
                return lock;
            }
            // SAFETY: plain sleep.
            unsafe { Sleep(2) };
        }
    }
}

impl Drop for LoaderLock {
    fn drop(&mut self) {
        // SAFETY: taken by `now` on this thread.
        unsafe { LdrUnlockLoaderLock(0, self.0) };
    }
}

/// One walk at a time: two walkers that suspend each other in the middle of
/// a walk wait on each other's locks for good.
static WALKS: Mutex<()> = Mutex::new(());
/// The thread a walk holds suspended (its handle), for [`watch`]; 0 if none.
static HELD: AtomicUsize = AtomicUsize::new(0);
/// When it was suspended (`GetTickCount64`).
static HELD_SINCE: AtomicU64 = AtomicU64::new(0);
/// How many threads [`watch`] has resumed.
static LET_GO: AtomicU64 = AtomicU64::new(0);
/// The id of [`watch`]'s thread (never suspended: it ends a walk that waits).
static WATCH_ID: AtomicU32 = AtomicU32::new(0);
/// How long a thread stays suspended at most. A walk takes microseconds;
/// one that lasts this long waits on a lock its thread holds.
const HOLD_MS: u64 = 100;

fn start_watch() {
    static WATCH: AtomicBool = AtomicBool::new(false);
    if !WATCH.swap(true, Ordering::AcqRel) {
        let _ = std::thread::Builder::new().name("stack watch".into()).spawn(watch);
    }
}

/// Resumes the thread a walk holds if the walk does not end: the system's
/// unwinder takes locks of its own, and the suspended thread may hold one
/// (it would never give it back, and the walk would never resume it). And
/// ends the process where a crash's dump does not ([`END_AT`]). It takes no
/// lock, allocates nothing and prints nothing itself.
fn watch() {
    WATCH_ID.store(current(), Ordering::Release);
    loop {
        // SAFETY: plain sleep.
        unsafe { Sleep(10) };
        let now = ticks();
        let end_at = END_AT.load(Ordering::Acquire);
        if end_at != 0 && now >= end_at {
            // SAFETY: ends this process.
            unsafe { TerminateProcess(GetCurrentProcess(), END_CODE.load(Ordering::Acquire)) };
        }
        let held = HELD.load(Ordering::Acquire);
        if held == 0 || now.saturating_sub(HELD_SINCE.load(Ordering::Acquire)) < HOLD_MS {
            continue;
        }
        if HELD.compare_exchange(held, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            // SAFETY: the walk keeps the handle open until `LET_GO` counts.
            unsafe { ResumeThread(held as HANDLE) };
            LET_GO.fetch_add(1, Ordering::Release);
        }
    }
}

/// Current and base scheduling priority (0-31), and affinity.
type Priority = (i32, i32, usize);

/// The thread's frames and its priority. No frames if the walk had to let
/// the thread go before it ended, or if the loader's lock was not to be had.
pub(crate) fn frames_of(thread: HANDLE) -> (Vec<u64>, Priority) {
    start_watch();
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    let _one = WALKS.lock().unwrap_or_else(|e| e.into_inner());
    let (whole, priority) = walk(thread, &mut frames, LOCK_MS, || false);
    if !whole {
        frames.clear();
    }
    (frames, priority)
}

/// Walks the thread into `frames` (as large as it needs), and whether the
/// loader's lock was to be had for it within `wait` milliseconds: what
/// unwinds needs the modules to stay as they are. Without it, no more than
/// the thread's `Rip`. `lent`: whether the caller has seen to that lock.
fn walk(thread: HANDLE, frames: &mut Vec<u64>, wait: u64, lent: impl Fn() -> bool) -> (bool, Priority) {
    let began = ticks();
    loop {
        let (whole, priority) = walk_once(thread, frames, &lent);
        if whole || ticks().saturating_sub(began) >= wait {
            return (whole, priority);
        }
        // SAFETY: plain sleep.
        unsafe { Sleep(2) };
    }
}

/// One try of [`walk`]. The loader's lock is tried for only after the
/// thread's context was read: that can wait for good (see [`LIMIT_MS`]), and
/// the lock held through it would stop every thread that starts, ends or
/// loads a module. A thread that holds the lock itself is let go and stopped
/// again, so it can give it back.
fn walk_once(thread: HANDLE, frames: &mut Vec<u64>, lent: &impl Fn() -> bool) -> (bool, Priority) {
    frames.clear();
    let mut info: BasicInfo = BasicInfo {
        exit_status: 0,
        teb: std::ptr::null(),
        client_id: [0; 2],
        affinity: 0,
        priority: 0,
        base_priority: 0,
    };
    // Suspended first: a running thread may exit and free its TEB between
    // the query and the read below.
    let let_go = LET_GO.load(Ordering::Acquire);
    HELD_SINCE.store(ticks(), Ordering::Release);
    // SAFETY: a thread of this process that is not this one.
    if unsafe { SuspendThread(thread) } == u32::MAX {
        return (true, (0, 0, 0));
    }
    HELD.store(thread as usize, Ordering::Release);
    // Resumes the thread unless the watch did (or is about to: then waits
    // until it has, as the caller may close the handle), and says which.
    let resume = || {
        if HELD.swap(0, Ordering::AcqRel) == thread as usize {
            // SAFETY: suspended above, and not resumed by the watch.
            unsafe { ResumeThread(thread) };
            return true;
        }
        while LET_GO.load(Ordering::Acquire) == let_go {
            // SAFETY: plain sleep.
            unsafe { Sleep(0) };
        }
        false
    };
    // SAFETY: writes `info`, whose layout and size are the system's.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadBasicInformation,
            (&raw mut info).cast(),
            size_of::<BasicInfo>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status != 0 || info.teb.is_null() {
        resume();
        return (true, (0, 0, 0));
    }
    // SAFETY: the TEB of a suspended thread of this process: its NT_TIB
    // holds the stack base at +8 and the stack limit at +0x10.
    let (high, low) = unsafe { (info.teb.add(1).read(), info.teb.add(2).read()) };
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_FULL_AMD64;
    let mut whole = true;
    let mut lock = None;
    // SAFETY: reads the thread suspended above; nothing until the resume
    // allocates or takes a lock the thread could hold besides the unwinder's
    // own, and `watch` ends the wait on one of those.
    if unsafe { GetThreadContext(thread, &mut context.0) } != 0 {
        let lent = lent();
        if !lent {
            lock = LoaderLock::now();
        }
        whole = lent || lock.is_some();
        if whole {
            unwind_into_guarded(context.0, low, high, frames);
        } else {
            frames.push(context.0.Rip);
        }
    }
    if !resume() {
        // Walked in part while the thread ran: not its stack.
        frames.clear();
    }
    // (Not before the resume: giving it back may wake a waiter, with a lock
    // the thread may hold.)
    drop(lock);
    (whole, (info.priority, info.base_priority, info.affinity))
}

/// The thread's name into `out`; nothing is allocated (as by [`name_of`]).
fn name_into(out: &mut Line, thread: HANDLE) {
    /// `ThreadNameInformation`: a `UNICODE_STRING` and the text.
    const NAME: i32 = 38;
    const HEAD: usize = 8;
    #[repr(align(8))]
    struct Buffer([u16; 136]);
    let mut buffer = Buffer([0; 136]);
    // SAFETY: writes the buffer, whose size is passed.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            NAME,
            (&raw mut buffer).cast(),
            size_of::<Buffer>() as u32,
            std::ptr::null_mut(),
        )
    };
    let length = usize::from(buffer.0[0]) / 2;
    if status < 0 {
        return;
    }
    for c in char::decode_utf16(buffer.0.get(HEAD..HEAD + length).unwrap_or(&[]).iter().copied()) {
        let _ = out.write_char(c.unwrap_or('?'));
    }
}

pub(crate) fn start_of(thread: HANDLE) -> usize {
    let mut start = 0usize;
    // SAFETY: writes one pointer-sized start address.
    unsafe {
        NtQueryInformationThread(
            thread,
            ThreadQuerySetWin32StartAddress,
            (&raw mut start).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        )
    };
    start
}

pub(crate) fn name_of(thread: HANDLE) -> String {
    let mut name = std::ptr::null_mut();
    // SAFETY: the system allocates the string; we free it with LocalFree.
    unsafe {
        if GetThreadDescription(thread, &mut name) < 0 || name.is_null() {
            return String::new();
        }
        let len = (0..).take_while(|&i| *name.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
        LocalFree(name.cast::<c_void>());
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_threads_stack_unwinds_to_its_start() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let parked = std::thread::spawn(move || {
            // SAFETY: plain query.
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            stop_rx.recv().ok();
        });
        let id = rx.recv().unwrap();
        // SAFETY: a thread of this process.
        let thread = unsafe {
            windows_sys::Win32::System::Threading::OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                0,
                id,
            )
        };
        assert!(!thread.is_null());
        let (frames, _) = frames_of(thread);
        // Waiting in the kernel, several frames down from the thread start.
        assert!(frames.len() >= 3, "{frames:?}");
        assert!(start_of(thread) != 0);
        // SAFETY: opened above.
        unsafe { CloseHandle(thread) };
        dump_stacks();
        stop_tx.send(()).unwrap();
        parked.join().unwrap();
    }

    /// Runs this test program's [`child`] as `what`: its exit code (`None`:
    /// it had to be ended after 25 s) and what it printed. `read`: that is
    /// read as it comes (else not before the process ended).
    fn run_child(what: &str, read: bool) -> (Option<i32>, String) {
        use std::io::Read;
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "stacks::tests::child", "--ignored", "--nocapture"])
            .env("VICTORY_STACKS_CHILD", what)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stderr.take().unwrap();
        let (go, gone) = std::sync::mpsc::channel::<()>();
        let reader = std::thread::spawn(move || {
            if !read {
                gone.recv().ok();
            }
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            text
        });
        let began = std::time::Instant::now();
        let code = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code();
            }
            if began.elapsed().as_secs() >= 25 {
                child.kill().unwrap();
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        drop(go);
        (code, reader.join().unwrap())
    }

    /// A real fault: the handlers, the filter and the system's own end run.
    fn crash() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }
        // (No debugger is started, no box shown.)
        // SAFETY: plain call, then the fault asked for: nothing runs on.
        unsafe {
            SetErrorMode(3);
            std::arch::asm!("mov qword ptr [{p}], {p}", p = in(reg) 0usize);
        }
    }
    const CRASHED: Option<i32> = Some(0xC000_0005_u32 as i32);

    /// A thread that takes the loader's lock and keeps it.
    fn hold_the_loaders_lock() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut cookie = 0;
            // SAFETY: taken for good, by a test process that ends itself.
            let status = unsafe { LdrLockLoaderLock(0, std::ptr::null_mut(), &mut cookie) };
            tx.send(status).unwrap();
            loop {
                std::thread::park();
            }
        });
        assert!(rx.recv().unwrap() >= 0);
    }

    /// Waits until the watch and the walker run (5 s at most).
    fn started() {
        let began = std::time::Instant::now();
        while (WATCH_ID.load(Ordering::Acquire) == 0 || WALKER.id.load(Ordering::Acquire) == 0)
            && began.elapsed().as_secs() < 5
        {
            std::thread::yield_now();
        }
    }

    /// The process of the tests below, not a test.
    #[test]
    #[ignore = "run by the tests of this file in a process of its own"]
    fn child() {
        // (Ended so in every case: with the loader's lock held it cannot
        // exit otherwise.)
        // SAFETY: ends this process.
        let end = |code: u32| unsafe {
            TerminateProcess(GetCurrentProcess(), code);
        };
        match std::env::var("VICTORY_STACKS_CHILD").as_deref() {
            // The dump is the first thing the process does here.
            Ok("first") => end(if dump_stacks() { 40 } else { 41 }),
            Ok("locked") => {
                prepare();
                started();
                hold_the_loaders_lock();
                end(if dump_stacks() { 50 } else { 51 });
            }
            // Not prepared: the walker cannot begin.
            Ok("unprepared") => {
                hold_the_loaders_lock();
                end(if WALKER.dump(1500) { 60 } else { 61 });
            }
            // Its thread panics at the first dump.
            Ok("dead") => {
                static DIES: Walker = Walker::new(|_, _| panic!("told to"));
                let began = std::time::Instant::now();
                let dumped = DIES.dump(LIMIT_MS) || DIES.dump(LIMIT_MS);
                end(if !dumped && began.elapsed().as_secs() < 10 { 90 } else { 91 });
            }
            // Nobody reads standard error, and it is full.
            Ok("full") => {
                prepare();
                started();
                std::thread::spawn(|| {
                    loop {
                        line(format_args!("{}", "x".repeat(390)));
                    }
                });
                std::thread::sleep(std::time::Duration::from_secs(2));
                dump_or_end_by(&WALKER, 1500, 78);
                end(79);
            }
            // The crashing thread holds what it holds: the dump is whole.
            Ok("holder") => {
                use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapLock};
                crate::crash::report_crashes();
                started();
                let _said = std::io::stderr().lock();
                // SAFETY: taken for good, by a test process that ends itself.
                unsafe {
                    HeapLock(GetProcessHeap());
                    LdrLockLoaderLock(0, std::ptr::null_mut(), &mut 0);
                }
                crash();
            }
            // The walk does not come back.
            Ok("stuck") => {
                static STUCK: Walker = Walker::new(|walker, _| {
                    walker.at.store(1234, Ordering::Release);
                    let _lock = LoaderLock::take(LOCK_MS);
                    loop {
                        std::thread::park();
                    }
                });
                dump_or_end_by(&STUCK, 1500, 77);
                end(70);
            }
            // As a title ends from a crash, with the loader's lock held by
            // another thread for good.
            Ok("crash") => {
                crate::crash::report_crashes();
                started();
                hold_the_loaders_lock();
                crash();
            }
            _ => {}
        }
    }

    /// A dump while some thread holds the loader's lock for good ends, with
    /// where each thread is alone (named all the same), and says so.
    #[test]
    fn a_dump_ends_with_the_loaders_lock_held() {
        let (code, text) = run_child("locked", true);
        assert_eq!(code, Some(50), "{text}");
        assert!(text.contains("where each thread is, alone"), "{text}");
        assert!(text.contains("stacks of ") && text.contains("    #0  ntdll.dll+0x"), "{text}");
        assert!(!text.contains("    #1  "), "{text}");
    }

    /// Nothing prepared, the lock held: the walker cannot start, the asking
    /// thread goes on.
    #[test]
    fn a_dump_that_cannot_begin_is_given_up() {
        let (code, text) = run_child("unprepared", true);
        assert_eq!(code, Some(61), "{text}");
        assert!(text.contains("did not end in 1500 ms"), "{text}");
    }

    /// A dump may be the first thing a process does, and names modules.
    #[test]
    fn a_dump_may_come_first() {
        let (code, text) = run_child("first", true);
        assert_eq!(code, Some(40), "{text}");
        assert!(text.contains("stacks of ") && text.contains("ntdll.dll+0x"), "{text}");
        assert!(text.contains("    #3  ") && text.contains("start ") && !text.contains("alone"), "{text}");
    }

    /// A walk that never comes back (and holds the loader's lock): the
    /// process ends all the same, with the crash's code, naming the thread.
    #[test]
    fn a_stuck_walk_does_not_keep_the_process() {
        let (code, text) = run_child("stuck", true);
        assert_eq!(code, Some(77), "{text}");
        assert!(text.contains("it stands at thread 1234"), "{text}");
    }

    /// A crash's report, the stacks and the end: none waits for the loader's
    /// lock, which another thread holds all the while.
    #[test]
    fn a_crash_ends_with_the_loaders_lock_held() {
        let (code, text) = run_child("crash", true);
        let me = std::env::current_exe().unwrap();
        let me = me.file_name().unwrap().to_string_lossy();
        assert_eq!(code, CRASHED, "{text}");
        assert!(text.contains(&format!("first-chance exception 0xc0000005 at {me}+0x")), "{text}");
        assert!(text.contains(&format!("unhandled exception 0xc0000005 at {me}+0x")), "{text}");
        assert!(text.contains("stacks of ") && text.contains("  walks thread "), "{text}");
        assert!(text.contains("the process ends here (0xc0000005)"), "{text}");
    }

    /// The thread that crashes holds the heap's lock, standard error's and
    /// the loader's: the dump is whole, with names, and the process goes the
    /// usual way after it.
    #[test]
    fn a_crash_with_locks_held_dumps_the_stacks() {
        let (code, text) = run_child("holder", true);
        assert_eq!(code, CRASHED, "{text}");
        let stacks = text.split("stacks of ").nth(1).unwrap_or_default();
        assert!(stacks.contains("    #3  ") && stacks.contains("ntdll.dll+0x"), "{text}");
        assert!(!text.contains("alone") && !text.contains("the process ends here"), "{text}");
    }

    /// A walker that panicked is not waited for.
    #[test]
    fn a_dead_walker_is_given_up_at_once() {
        let (code, text) = run_child("dead", true);
        assert_eq!(code, Some(90), "{text}");
        assert!(text.contains("its thread is no more"), "{text}");
    }

    /// Standard error is a full pipe nobody reads: what is said waits for
    /// good, the process ends all the same.
    #[test]
    fn a_full_pipe_does_not_keep_the_process() {
        assert_eq!(run_child("full", false).0, Some(78));
    }

    /// A line longer than its buffer is cut, and still ends.
    #[test]
    fn long_lines_are_cut() {
        let mut line = Line::new();
        for _ in 0..3 {
            write!(line, "{}", "x".repeat(250)).unwrap();
        }
        assert_eq!(line.len, Line::SIZE - 1);
    }

    /// Times no `Duration` holds are left out instead of panicking the dump
    /// thread (`from_secs_f64` panicked on `inf`); the rest come in order.
    #[test]
    fn schedules_skip_times_out_of_range() {
        let secs = |list| {
            schedule(list)
                .iter()
                .map(|d| d.as_secs_f64())
                .collect::<Vec<_>>()
        };
        assert_eq!(secs("30, 5,x,-2,inf,NaN,1e20"), [0.0, 5.0, 30.0]);
        assert!(schedule("").is_empty());
    }
}
