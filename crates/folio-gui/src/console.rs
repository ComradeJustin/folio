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

/// Say what went wrong: in the terminal, or with no terminal in a box of
/// the system's, so that a window that could not open does not just fail
/// to appear.
pub fn report(message: &str) {
    #[cfg(windows)]
    system::report(message);
    #[cfg(not(windows))]
    eprintln!("folio: {message}");
}
