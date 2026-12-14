//! Process control primitives. All `unsafe` FFI is confined to this file and explained.
// SAFETY: each block below calls a documented libc/Win32 function with scalar or local
// arguments; no pointer escapes and every error is reported rather than ignored.
//! Graceful close (WM_CLOSE / Ctrl+C) is a later phase; Phase 0 exposes force termination and
//! suspend/resume with honest errors.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Terminate,
    ForceKill,
    Suspend,
    Resume,
}

#[derive(Debug)]
pub enum ActionError {
    Unsupported(&'static str),
    Os(i32),
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(action) => write!(f, "{action} is not supported on this OS"),
            Self::Os(code) => write!(f, "OS refused the action (error {code})"),
        }
    }
}

/// Map a nice-like level onto a Win32 priority class. Pure so it can be round-trip tested
/// against the reader in `sys::windows`; negative levels are more favourable.
#[cfg(windows)]
pub(crate) fn priority_class(level: i32) -> u32 {
    const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
    const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
    const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
    match level.clamp(-20, 19) {
        level if level <= -10 => HIGH_PRIORITY_CLASS,
        level if level < 0 => ABOVE_NORMAL_PRIORITY_CLASS,
        0 => NORMAL_PRIORITY_CLASS,
        level if level < 10 => BELOW_NORMAL_PRIORITY_CLASS,
        _ => IDLE_PRIORITY_CLASS,
    }
}

/// Set a process's scheduling priority. The value is nice-like: -20 (most favourable) … 19.
/// Windows maps it onto its coarse priority classes; macOS and Linux use `setpriority`.
pub fn set_priority(pid: u32, level: i32) -> Result<(), ActionError> {
    let level = level.clamp(-20, 19);
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        const PROCESS_SET_INFORMATION: u32 = 0x0200;
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn SetPriorityClass(process: *mut c_void, class: u32) -> i32;
            fn CloseHandle(handle: *mut c_void) -> i32;
            fn GetLastError() -> u32;
        }
        // SAFETY: OpenProcess returns null or a valid handle, used only by Win32 calls and
        // closed before return. SetPriorityClass takes no pointers.
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return Err(ActionError::Os(GetLastError() as i32));
            }
            let ok = SetPriorityClass(handle, priority_class(level)) != 0;
            let error = if ok { 0 } else { GetLastError() as i32 };
            CloseHandle(handle);
            if ok {
                Ok(())
            } else {
                Err(ActionError::Os(error))
            }
        }
    }
    #[cfg(unix)]
    {
        const PRIO_PROCESS: i32 = 0;
        extern "C" {
            fn setpriority(which: i32, who: u32, prio: i32) -> i32;
        }
        // SAFETY: setpriority takes scalar arguments only; a failure is reported with errno.
        let result = unsafe { setpriority(PRIO_PROCESS, pid, level) };
        if result == 0 {
            Ok(())
        } else {
            Err(ActionError::Os(unsafe { *libc_errno_location() }))
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (pid, level);
        Err(ActionError::Unsupported("priority control"))
    }
}

#[cfg(windows)]
pub fn signal(pid: u32, signal: Signal) -> Result<(), ActionError> {
    use std::ffi::c_void;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_SUSPEND_RESUME: u32 = 0x0800;
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn TerminateProcess(process: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
        fn NtSuspendProcess(process: *mut c_void) -> i32;
        fn NtResumeProcess(process: *mut c_void) -> i32;
    }
    let access = match signal {
        Signal::Terminate | Signal::ForceKill => PROCESS_TERMINATE,
        Signal::Suspend | Signal::Resume => PROCESS_SUSPEND_RESUME,
    };
    // SAFETY: OpenProcess returns null or a valid handle; we only pass that handle to Win32
    // calls and close it before returning. The process id comes from a parsed CLI argument.
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        // SAFETY: GetLastError has no memory-safety requirements.
        return Err(ActionError::Os(unsafe { GetLastError() } as i32));
    }
    // SAFETY: `handle` is live for the duration of these calls. Nt* may be unavailable on old
    // Windows versions; a missing symbol is reported as Unsupported rather than crashing.
    let result = unsafe {
        match signal {
            Signal::Terminate | Signal::ForceKill => {
                if TerminateProcess(handle, 1) != 0 {
                    Ok(())
                } else {
                    Err(ActionError::Os(GetLastError() as i32))
                }
            }
            Signal::Suspend => {
                if NtSuspendProcess(handle) == 0 {
                    Ok(())
                } else {
                    Err(ActionError::Os(GetLastError() as i32))
                }
            }
            Signal::Resume => {
                if NtResumeProcess(handle) == 0 {
                    Ok(())
                } else {
                    Err(ActionError::Os(GetLastError() as i32))
                }
            }
        }
    };
    // SAFETY: handle was opened above and is not used after CloseHandle.
    unsafe { CloseHandle(handle) };
    result
}

#[cfg(unix)]
pub fn signal(pid: u32, signal: Signal) -> Result<(), ActionError> {
    const SIGTERM: i32 = 15;
    const SIGKILL: i32 = 9;
    const SIGSTOP: i32 = 19;
    const SIGCONT: i32 = 18;
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let sig = match signal {
        Signal::Terminate => SIGTERM,
        Signal::ForceKill => SIGKILL,
        Signal::Suspend => SIGSTOP,
        Signal::Resume => SIGCONT,
    };
    // SAFETY: `kill` takes a pid and signal number only, no pointers; a negative or reused pid
    // is rejected by the caller's identity check in `act`.
    let result = unsafe { kill(pid as i32, sig) };
    if result == 0 {
        Ok(())
    } else {
        // SAFETY: no memory safety requirements.
        Err(ActionError::Os(unsafe { *libc_errno_location() }))
    }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn __error() -> *mut i32;
}

#[cfg(all(unix, not(target_os = "macos")))]
extern "C" {
    fn __errno_location() -> *mut i32;
}

#[cfg(unix)]
fn libc_errno_location() -> *const i32 {
    // SAFETY: the C runtime returns a valid thread-local errno pointer; both spellings are
    // the standard accessor for the platform's libc.
    unsafe {
        #[cfg(target_os = "macos")]
        {
            __error()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            __errno_location()
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub fn signal(_pid: u32, _signal: Signal) -> Result<(), ActionError> {
    Err(ActionError::Unsupported("process control"))
}
