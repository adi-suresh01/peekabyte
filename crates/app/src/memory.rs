//! Keeps the memory of the app small.

use std::cell::Cell;
use std::ffi::c_void;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};

unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
}

/// Settings of macOS. The first two are for its allocator: pack small blocks
/// tightly, and give large ones back when freed. Together they save 10 to 25 MB.
/// The last one has views drawn by the processor. The graphics chip takes 100 MB
/// for it whenever something changes, such as while scrolling. Apple does not
/// document this one. Should it go away, the app works as before, with more memory.
const SETTINGS: [(&str, &str); 3] = [("MallocSpaceEfficient", "1"), ("MallocLargeCache", "0"), ("CA_ACCEL_BACKING", "0")];

/// Starts the app over with these settings, which are only read when a process
/// starts. Call this first. It returns when they are in place, or if
/// starting over fails, because the app also works without them.
pub fn start_lean() {
    if SETTINGS.iter().all(|(name, _)| std::env::var_os(name).is_some()) {
        return;
    }
    if let Ok(app) = std::env::current_exe() {
        // Replaces this process and keeps its id, so nothing else notices.
        let _ = Command::new(app).args(std::env::args_os().skip(1)).envs(SETTINGS).exec();
    }
}

/// Returns freed memory in a moment, once the work under way is done. The
/// allocator would otherwise keep several megabytes for later use.
pub fn release_soon() {
    thread_local!(static WAITING: Cell<bool> = const { Cell::new(false) });
    if WAITING.replace(true) {
        return;
    }
    let soon = DispatchTime::try_from(Duration::from_secs(1)).unwrap_or(DispatchTime::NOW);
    let _ = DispatchQueue::main().after(soon, || {
        WAITING.set(false);
        // No zone means all of them, and no goal means as much as possible.
        unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    });
}

/// What the app uses now, in bytes, as Activity Monitor shows it.
pub fn footprint() -> u64 {
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let done = unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, std::ptr::from_mut(&mut info).cast()) };
    if done == 0 { info.ri_phys_footprint } else { 0 }
}
