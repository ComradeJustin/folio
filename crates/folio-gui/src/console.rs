//! Saying things to whoever started the window.
//!
//! On Windows the window is not a program of the terminal: double-clicked,
//! or started from a shortcut, it brings no console up with it. That leaves
//! it with nowhere to print when it *is* started from a terminal, so the
//! first thing it does is take up the terminal it was started from, if
//! there is one; and with no terminal at all, what goes wrong before there
//! is a window to say it in is said in a box of the system's.

#[cfg(windows)]
mod system {
    use std::{
        ffi::c_void,
        sync::atomic::{AtomicBool, Ordering},
    };

    type Handle = *mut c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const INVALID_HANDLE: Handle = -1isize as Handle;
    const GENERIC_READ_WRITE: u32 = 0x8000_0000 | 0x4000_0000;
    const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
    const OPEN_EXISTING: u32 = 3;
    const MB_ICONERROR: u32 = 0x10;
    const FILE_TYPE_DISK: u32 = 1;
    const FILE_TYPE_CHAR: u32 = 2;
    const FILE_TYPE_PIPE: u32 = 3;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn GetStdHandle(which: u32) -> Handle;
        fn SetStdHandle(which: u32, handle: Handle) -> i32;
        fn GetFileType(handle: Handle) -> u32;
        fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const c_void,
            creation: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(owner: Handle, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    /// Whether there is anywhere for what is printed to be read.
    static HEARD: AtomicBool = AtomicBool::new(false);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn attach() {
        // SAFETY: these are calls into the system with values of the kinds
        // it documents; the one pointer passed is to a string that ends in
        // a nought and outlives the call.
        unsafe {
            let missing = |which: u32| {
                let handle = GetStdHandle(which);
                handle.is_null() || handle == INVALID_HANDLE
            };
            // Whether what is written there is read: by a terminal, or into
            // a file or another program. (It may also go nowhere at all,
            // which is how a window started by `folio` is set going.)
            let read = |which: u32| {
                let handle = GetStdHandle(which);
                let mut mode = 0;
                match GetFileType(handle) {
                    FILE_TYPE_DISK | FILE_TYPE_PIPE => true,
                    FILE_TYPE_CHAR => GetConsoleMode(handle, &mut mode) != 0,
                    _ => false,
                }
            };
            // Output that has somewhere to go already is left going there.
            let (out, err) = (missing(STD_OUTPUT_HANDLE), missing(STD_ERROR_HANDLE));
            if (!out && read(STD_OUTPUT_HANDLE)) || (!err && read(STD_ERROR_HANDLE)) {
                HEARD.store(true, Ordering::Relaxed);
            }
            if !(out || err) || AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }
            let name = wide("CONOUT$");
            let console = CreateFileW(
                name.as_ptr(),
                GENERIC_READ_WRITE,
                FILE_SHARE_READ_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            if console.is_null() || console == INVALID_HANDLE {
                return;
            }
            if out {
                SetStdHandle(STD_OUTPUT_HANDLE, console);
            }
            if err {
                SetStdHandle(STD_ERROR_HANDLE, console);
            }
            HEARD.store(true, Ordering::Relaxed);
        }
    }

    pub fn report(message: &str) {
        eprintln!("folio: {message}");
        alert(message);
    }

    pub fn heard() -> bool {
        HEARD.load(Ordering::Relaxed)
    }

    /// Say something in a box, where nothing that is printed is read.
    pub fn alert(message: &str) {
        if HEARD.load(Ordering::Relaxed) {
            return;
        }
        let (text, caption) = (wide(message), wide("folio"));
        // SAFETY: both strings end in a nought and outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_ICONERROR,
            );
        }
    }
}

/// Take up the terminal this was started from, if it was started from one,
/// so that what is printed is printed there.
pub fn attach() {
    #[cfg(windows)]
    system::attach();
}

/// Whether what is printed has anywhere to be read: a terminal, a file, or
/// another program. (To be asked once `attach` has been called.)
pub fn heard() -> bool {
    #[cfg(windows)]
    {
        system::heard()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Say what went wrong: in the terminal, or with no terminal in a box of
/// the system's, so that a window that could not open does not just fail
/// to appear.
pub fn report(message: &str) {
    #[cfg(windows)]
    system::report(message);
    #[cfg(not(windows))]
    eprintln!("folio: {message}");
}

/// Keep account of what goes wrong where nothing was expected to. A window
/// that is gone without a word is no help to anyone: what stopped it is
/// said where it can be read (the terminal, or with none a box of the
/// system's), and is added to a file, to be looked at afterwards.
///
/// This is for what stops the window itself. Some of what other threads
/// are asked for is allowed to go wrong and is caught where it does
/// (turning LaTeX into Typst, for one), and none of that is news.
pub fn keep_account(log: Option<std::path::PathBuf>) {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        usual(info);
        if std::thread::current().name() != Some("main") {
            return;
        }
        let said = format!("folio {} stopped: {info}", env!("CARGO_PKG_VERSION"));
        if let Some(log) = &log {
            use std::io::Write;
            if let Some(folder) = log.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let when = stamp(since.map_or(0, |since| since.as_secs()));
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log);
            if let Ok(mut file) = file {
                let _ = writeln!(
                    file,
                    "{when}
{said}
"
                );
            }
        }
        #[cfg(windows)]
        system::alert(&said);
    }));
}

/// A moment, as seconds since the start of 1970, written as a date and a
/// time of day (by the clock at Greenwich).
fn stamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // The date of a count of days: the reckoning that takes years to start
    // in March, so that the day a leap year adds is the last of its year.
    let shifted = days as i64 + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let day_of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_is_written_as_a_date_and_a_time() {
        assert_eq!(stamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(stamp(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(stamp(1_000_000_000), "2001-09-09 01:46:40 UTC");
        assert_eq!(stamp(1_796_083_199), "2026-11-30 23:59:59 UTC");
    }
}
