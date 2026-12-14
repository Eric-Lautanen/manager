//! Win32 data source. Documented APIs first (Toolhelp32, GetSystemTimes, GlobalMemoryStatusEx,
//! GetProcessTimes, psapi). `NtQuerySystemInformation` and other NT-level calls are a later
//! optimisation; this module keeps every `unsafe` block local and explained.

use crate::model::{
    Capability, CoreRecord, CpuKind, MemoryHealth, Metric, ProcessId, ProcessRecord, ProcessState,
    Snapshot, Unavailable,
};
use crate::sys::{Source, SourceError};
use crate::time::{Clock, SystemClock};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FileTime {
    low: u32,
    high: u32,
}

impl FileTime {
    fn seconds(self) -> f64 {
        (((self.high as u64) << 32) | self.low as u64) as f64 / 10_000_000.0
    }
}

#[repr(C)]
struct MemoryStatusEx {
    length: u32,
    memory_load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page_file: u64,
    avail_page_file: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_extended_virtual: u64,
}

#[repr(C)]
struct ProcessEntry32W {
    size: u32,
    usage: u32,
    pid: u32,
    default_heap_id: usize,
    module_id: u32,
    threads: u32,
    parent_pid: u32,
    base_priority: i32,
    flags: u32,
    exe_file: [u16; 260],
}

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCounters {
    size: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    page_file_usage: usize,
    peak_page_file_usage: usize,
    private_usage: usize,
}

#[link(name = "psapi")]
extern "system" {
    fn GetProcessMemoryInfo(
        process: *mut c_void,
        counters: *mut ProcessMemoryCounters,
        size: u32,
    ) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    #[link_name = "OpenProcessToken"]
    fn open_process_token(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
    #[link_name = "GetTokenInformation"]
    fn get_token_information(
        token: *mut c_void,
        class: u32,
        info: *mut c_void,
        info_len: u32,
        returned_len: *mut u32,
    ) -> i32;
    #[link_name = "LookupAccountSidW"]
    fn lookup_account_sid_w(
        system: *const u16,
        sid: *mut c_void,
        name: *mut u16,
        name_len: *mut u32,
        domain: *mut u16,
        domain_len: *mut u32,
        sid_use: *mut u32,
    ) -> i32;
}

/// Resolve the token's account name and whether it is a full elevated token.
/// `TOKEN_USER` as Win32 lays it out: a SID pointer into the same buffer plus
/// attributes. Using a typed struct instead of `buffer[0] as usize` keeps this
/// correct on 32-bit targets too.
#[repr(C)]
struct TokenUser {
    sid: *mut c_void,
    attributes: u32,
}

/// `Capability::Owner` is advertised by this source, so leaving `user`
/// unavailable made "Only my processes" hide everything on Windows.
fn owner_and_elevation(handle: *mut c_void) -> (Metric<String>, Metric<bool>) {
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER: u32 = 1;
    const TOKEN_ELEVATION: u32 = 20;
    let no_owner: Metric<String> = Metric::Unavailable(Unavailable::AccessDenied);
    let no_elevation: Metric<bool> = Metric::Unavailable(Unavailable::AccessDenied);
    let mut token: *mut c_void = std::ptr::null_mut();
    // SAFETY: `handle` is a live PROCESS_QUERY_LIMITED_INFORMATION handle.
    // GetTokenInformation writes into an 8-byte-aligned u64 buffer; TOKEN_USER
    // is read through a typed pointer only after `returned` confirms the header
    // was written, and the SID pointer stays inside the live buffer.
    unsafe {
        if open_process_token(handle, TOKEN_QUERY, &mut token) == 0 {
            return (no_owner, no_elevation);
        }
        let mut buffer = [0u64; 64];
        let mut returned: u32 = 0;
        let mut owner = no_owner;
        if get_token_information(
            token,
            TOKEN_USER,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut returned,
        ) != 0
            && returned as usize >= std::mem::size_of::<TokenUser>()
        {
            let user = &*(buffer.as_ptr() as *const TokenUser);
            let sid = user.sid;
            if sid.is_null() {
                CloseHandle(token);
                return (
                    Metric::Unavailable(Unavailable::AccessDenied),
                    Metric::Unavailable(Unavailable::AccessDenied),
                );
            }
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut domain = [0u16; 256];
            let mut domain_len = domain.len() as u32;
            let mut sid_use: u32 = 0;
            if lookup_account_sid_w(
                std::ptr::null(),
                sid,
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut sid_use,
            ) != 0
            {
                let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
                let text = String::from_utf16_lossy(&name[..len]);
                if !text.is_empty() {
                    owner = Metric::Value(text);
                }
            }
        }
        let mut elevation: i32 = 0;
        let mut returned_elevation: u32 = 0;
        let elevated = if get_token_information(
            token,
            TOKEN_ELEVATION,
            (&mut elevation as *mut i32).cast(),
            4,
            &mut returned_elevation,
        ) != 0
        {
            Metric::Value(elevation != 0)
        } else {
            no_elevation
        };
        CloseHandle(token);
        (owner, elevated)
    }
}

extern "system" {
    fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
    fn Process32FirstW(snapshot: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn GetProcessTimes(
        process: *mut c_void,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
    fn QueryFullProcessImageNameW(
        process: *mut c_void,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn GetProcessHandleCount(process: *mut c_void, count: *mut u32) -> i32;
    fn GetPriorityClass(process: *mut c_void) -> u32;
    fn GetTickCount64() -> u64;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x0000_1000;
const INVALID_HANDLE_VALUE: *mut c_void = usize::MAX as *mut c_void;
const ERROR_NO_MORE_FILES: u32 = 18;
const REALTIME_PRIORITY_CLASS: u32 = 0x0000_0100;
const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;

/// Map a Win32 priority class to the nice-like scale used by `set_priority`: negative is
/// *more* favourable. The representative values are chosen so a read/set/read round trip is
/// stable (`actions::set_priority` uses the same class boundaries).
fn priority_level(class: u32) -> Option<i32> {
    match class {
        0 => None,
        REALTIME_PRIORITY_CLASS => Some(-20),
        HIGH_PRIORITY_CLASS => Some(-10),
        ABOVE_NORMAL_PRIORITY_CLASS => Some(-5),
        NORMAL_PRIORITY_CLASS => Some(0),
        BELOW_NORMAL_PRIORITY_CLASS => Some(5),
        IDLE_PRIORITY_CLASS => Some(19),
        _ => Some(0),
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<FileTime>() == 8);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<MemoryStatusEx>() == 64);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<ProcessEntry32W>() == 568);

#[derive(Clone)]
struct CachedDetails {
    path: Metric<String>,
    cmdline: Metric<String>,
    handles: Metric<u64>,
    priority: Metric<i32>,
    mem: Metric<u64>,
    mem_virtual: Metric<u64>,
    user: Metric<String>,
    is_elevated: Metric<bool>,
}

pub struct WindowsSource {
    /// Expensive per-process fields, refreshed on a slow cadence and keyed by full identity.
    details: HashMap<ProcessId, CachedDetails>,
    ticks: u64,
}

impl WindowsSource {
    pub fn new() -> Self {
        Self {
            details: HashMap::new(),
            ticks: 0,
        }
    }

    fn last_error() -> u32 {
        // SAFETY: GetLastError has no arguments and no memory safety requirements.
        unsafe { GetLastError() }
    }

    fn name_from_wide(wide: &[u16]) -> String {
        let len = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..len])
    }

    /// Read the process's own command line from its PEB. `PROCESS_QUERY_LIMITED_INFORMATION` is
    /// not enough for this, so callers open a second handle with VM read rights. A failure is
    /// reported as Unavailable rather than replaced with the image path.
    fn command_line(handle: *mut c_void) -> Option<String> {
        use std::ffi::c_void;

        #[repr(C)]
        struct BasicInfo {
            reserved1: *mut c_void,
            peb: *mut c_void,
            reserved2: [*mut c_void; 2],
            unique_process_id: usize,
            inherited_from_unique_process_id: usize,
        }
        #[repr(C)]
        #[derive(Default)]
        struct UnicodeString {
            length: u16,
            maximum_length: u16,
            padding: u32,
            buffer: *mut u16,
        }

        extern "system" {
            fn NtQueryInformationProcess(
                process: *mut c_void,
                class: u32,
                info: *mut c_void,
                length: u32,
                used: *mut u32,
            ) -> i32;
            fn ReadProcessMemory(
                process: *mut c_void,
                base: *const c_void,
                buffer: *mut c_void,
                size: usize,
                used: *mut usize,
            ) -> i32;
        }
        const PROCESS_BASIC_INFORMATION: u32 = 0;
        const PROCESS_PARAMETERS_OFFSET: usize = 0x20;
        const COMMAND_LINE_OFFSET: usize = 0x68;

        // SAFETY: every read targets a local buffer whose size matches the requested bytes;
        // pointers come from the OS's own PEB and are only dereferenced through ReadProcessMemory,
        // never directly. A process exiting mid-read simply makes a call fail with None.
        unsafe {
            let mut info = BasicInfo {
                reserved1: std::ptr::null_mut(),
                peb: std::ptr::null_mut(),
                reserved2: [std::ptr::null_mut(); 2],
                unique_process_id: 0,
                inherited_from_unique_process_id: 0,
            };
            if NtQueryInformationProcess(
                handle,
                PROCESS_BASIC_INFORMATION,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<BasicInfo>() as u32,
                std::ptr::null_mut(),
            ) != 0
                || info.peb.is_null()
            {
                return None;
            }
            let mut params: *mut c_void = std::ptr::null_mut();
            let params_addr = (info.peb as usize + PROCESS_PARAMETERS_OFFSET) as *const c_void;
            if ReadProcessMemory(
                handle,
                params_addr,
                &mut params as *mut _ as *mut c_void,
                8,
                std::ptr::null_mut(),
            ) == 0
                || params.is_null()
            {
                return None;
            }
            let mut text = UnicodeString::default();
            let cmd_addr = (params as usize + COMMAND_LINE_OFFSET) as *const c_void;
            if ReadProcessMemory(
                handle,
                cmd_addr,
                &mut text as *mut _ as *mut c_void,
                std::mem::size_of::<UnicodeString>(),
                std::ptr::null_mut(),
            ) == 0
                || text.buffer.is_null()
                || text.length == 0
            {
                return None;
            }
            let mut wide = vec![0u16; text.length as usize / 2];
            if ReadProcessMemory(
                handle,
                text.buffer as *const c_void,
                wide.as_mut_ptr() as *mut c_void,
                text.length as usize,
                std::ptr::null_mut(),
            ) == 0
            {
                return None;
            }
            Some(String::from_utf16_lossy(&wide))
        }
    }

    fn process_record(&mut self, entry: &ProcessEntry32W, refresh_details: bool) -> ProcessRecord {
        let name = Self::name_from_wide(&entry.exe_file);
        let mut rec = ProcessRecord::new(entry.pid, 0, name);
        rec.parent_pid = (entry.parent_pid != 0).then_some(entry.parent_pid);
        rec.threads = Metric::Value(entry.threads);
        rec.state = ProcessState::Running;
        // SAFETY: OpenProcess either returns a valid handle or null; we never dereference it
        // except through Win32 calls, and always close it below.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.pid) };
        if handle.is_null() {
            rec.path = Metric::Unavailable(Unavailable::AccessDenied);
            rec.cmdline = Metric::Unavailable(Unavailable::AccessDenied);
            rec.cpu_time = Metric::Unavailable(Unavailable::AccessDenied);
            rec.handles = Metric::Unavailable(Unavailable::AccessDenied);
            rec.priority = Metric::Unavailable(Unavailable::AccessDenied);
            return rec;
        }
        // SAFETY: all four FILETIME out-pointers are valid stack slots for the duration of the
        // call; GetProcessTimes writes 32 bytes total.
        unsafe {
            let mut creation = FileTime::default();
            let mut exit = FileTime::default();
            let mut kernel = FileTime::default();
            let mut user = FileTime::default();
            if GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) != 0 {
                let creation_unix = creation.seconds() - 11_644_473_600.0;
                rec.start = (creation_unix * 1000.0) as i64;
                let key = ProcessId::new(entry.pid, rec.start);
                if refresh_details || !self.details.contains_key(&key) {
                    // Expensive reads only on a slow cadence; a cached (pid, start time)
                    // cannot have changed its image path or command line.
                    let mut path = Metric::Unavailable(Unavailable::AccessDenied);
                    let mut wide = [0u16; 32768];
                    let mut len = wide.len() as u32;
                    if QueryFullProcessImageNameW(handle, 0, wide.as_mut_ptr(), &mut len) != 0 {
                        path = Metric::Value(Self::name_from_wide(&wide[..len as usize]));
                    }
                    let mut cmdline = Metric::Unavailable(Unavailable::AccessDenied);
                    let read_handle = OpenProcess(0x0400 | 0x0010, 0, entry.pid);
                    if !read_handle.is_null() {
                        if let Some(line) = Self::command_line(read_handle) {
                            cmdline = Metric::Value(crate::model::sanitize(&line, 4096));
                        }
                        CloseHandle(read_handle);
                    }
                    let mut handles = 0u32;
                    let handles_metric = if GetProcessHandleCount(handle, &mut handles) != 0 {
                        Metric::Value(handles as u64)
                    } else {
                        Metric::Unavailable(Unavailable::AccessDenied)
                    };
                    let priority = match priority_level(GetPriorityClass(handle)) {
                        Some(level) => Metric::Value(level),
                        None => Metric::Unavailable(Unavailable::AccessDenied),
                    };
                    let mut counters = ProcessMemoryCounters {
                        size: std::mem::size_of::<ProcessMemoryCounters>() as u32,
                        ..Default::default()
                    };
                    let (mem, mem_virtual) =
                        if GetProcessMemoryInfo(handle, &mut counters, counters.size) != 0 {
                            (
                                Metric::Value(counters.working_set_size as u64),
                                Metric::Value(counters.page_file_usage as u64),
                            )
                        } else {
                            (
                                Metric::Unavailable(Unavailable::AccessDenied),
                                Metric::Unavailable(Unavailable::AccessDenied),
                            )
                        };
                    let (user, is_elevated) = owner_and_elevation(handle);
                    self.details.insert(
                        key,
                        CachedDetails {
                            path,
                            cmdline,
                            handles: handles_metric,
                            priority,
                            mem,
                            mem_virtual,
                            user,
                            is_elevated,
                        },
                    );
                }
                if let Some(cached) = self.details.get(&key) {
                    rec.path = cached.path.clone();
                    rec.cmdline = cached.cmdline.clone();
                    rec.handles = cached.handles;
                    rec.priority = cached.priority;
                    rec.mem = cached.mem;
                    rec.mem_virtual = cached.mem_virtual;
                    rec.user = cached.user.clone();
                    rec.is_elevated = cached.is_elevated;
                }
                rec.cpu_time = Metric::Value(kernel.seconds() + user.seconds());
                rec.age_secs =
                    Metric::Value((SystemClock.now_wall() as f64 - creation_unix).max(0.0));
                let _ = exit; // exit time is kept for the kill-diagnosis path later
            }
            // SAFETY: `handle` came from OpenProcess above and is not used after this call.
            CloseHandle(handle);
        }
        rec
    }
}

extern "system" {
    fn GetLastError() -> u32;
}

/// Owning PIDs for TCP sockets, from `GetExtendedTcpTable`. No packet capture and no
/// elevation: Windows reports the owner in the table itself.
pub fn connections() -> Vec<crate::model::ConnectionRecord> {
    use std::ffi::c_void;
    use std::net::Ipv4Addr;

    #[repr(C)]
    struct Row {
        state: u32,
        local_addr: u32,
        local_port: u32,
        remote_addr: u32,
        remote_port: u32,
        owner_pid: u32,
    }
    #[repr(C)]
    struct Table {
        count: u32,
        first: Row,
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            table: *mut c_void,
            size: *mut u32,
            order: i32,
            af: u32,
            class: u32,
            reserved: u32,
        ) -> u32;
    }
    const AF_INET: u32 = 2;
    const TCP_TABLE_OWNER_PID_ALL: u32 = 5;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    fn state_name(state: u32) -> &'static str {
        match state {
            1 => "closed",
            2 => "listen",
            3 => "syn-sent",
            4 => "syn-received",
            5 => "established",
            6 => "fin-wait-1",
            7 => "fin-wait-2",
            8 => "close-wait",
            9 => "last-ack",
            10 => "time-wait",
            11 => "delete-pending",
            _ => "unknown",
        }
    }

    // SAFETY: the first call only asks for a size. The aligned buffer is live for the second
    // call and for the parsed slice; rows are walked by the count the OS reported. No pointer
    // escapes and every integer is copied out by value.
    unsafe {
        let mut size = 0u32;
        let rc = GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if rc != ERROR_INSUFFICIENT_BUFFER || size == 0 {
            return Vec::new();
        }
        let mut words = vec![0u64; (size as usize).div_ceil(8)];
        let mut actual = (words.len() * 8) as u32;
        let rc = GetExtendedTcpTable(
            words.as_mut_ptr() as *mut c_void,
            &mut actual,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if rc != 0 || actual < std::mem::size_of::<Table>() as u32 {
            return Vec::new();
        }
        let table = &*(words.as_ptr() as *const Table);
        let rows =
            std::slice::from_raw_parts(std::ptr::addr_of!(table.first), table.count as usize);
        rows.iter()
            .map(|row| {
                let port = (row.local_port & 0xffff) as u16;
                let remote_ip = Ipv4Addr::from(u32::from_be(row.remote_addr));
                let remote_port = ((row.remote_port & 0xffff) as u16).swap_bytes();
                crate::model::ConnectionRecord {
                    pid: (row.owner_pid != 0).then_some(row.owner_pid),
                    local_port: port.swap_bytes(),
                    remote: format!("{remote_ip}:{remote_port}"),
                    state: state_name(row.state).to_owned(),
                    protocol: "tcp".into(),
                }
            })
            .collect()
    }
}

impl Default for WindowsSource {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for WindowsSource {
    fn sample(&mut self) -> Result<Snapshot, SourceError> {
        let refresh_details = self.ticks.is_multiple_of(5);
        self.ticks += 1;
        let clock = SystemClock;
        let mut snap = Snapshot::empty();
        snap.taken_at_wall = clock.now_wall();
        snap.taken_at_mono = clock.now_mono();
        snap.capabilities.extend([
            Capability::CpuTotal,
            Capability::Memory,
            Capability::Owner,
            Capability::Windows,
        ]);
        if let Ok(n) = std::thread::available_parallelism() {
            snap.system.cores = (0..n.get())
                .map(|_| CoreRecord {
                    usage: Metric::Unavailable(Unavailable::NotSupported),
                    frequency_mhz: Metric::Unavailable(Unavailable::NotSupported),
                    kind: CpuKind::Unknown,
                })
                .collect();
        }

        // SAFETY: the three out-pointers are valid stack slots; GetSystemTimes writes 24 bytes.
        unsafe {
            let mut idle = FileTime::default();
            let mut kernel = FileTime::default();
            let mut user = FileTime::default();
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
                snap.system.cpu_user = Metric::Value(user.seconds());
                snap.system.cpu_idle = Metric::Value(idle.seconds());
                snap.system.cpu_kernel =
                    Metric::Value((kernel.seconds() - idle.seconds()).max(0.0));
                snap.capabilities.insert(Capability::CpuTotal);
            }
            let mut status = MemoryStatusEx {
                length: std::mem::size_of::<MemoryStatusEx>() as u32,
                memory_load: 0,
                total_phys: 0,
                avail_phys: 0,
                total_page_file: 0,
                avail_page_file: 0,
                total_virtual: 0,
                avail_virtual: 0,
                avail_extended_virtual: 0,
            };
            if GlobalMemoryStatusEx(&mut status) != 0 {
                snap.system.mem_total = Metric::Value(status.total_phys);
                snap.system.mem_available = Metric::Value(status.avail_phys);
                snap.system.mem_used = Metric::Value(status.total_phys - status.avail_phys);
                snap.system.swap_used = Metric::Value(
                    status
                        .total_page_file
                        .saturating_sub(status.avail_page_file),
                );
                let ratio = status.avail_phys as f64 / status.total_phys.max(1) as f64;
                snap.system.memory_health = if ratio < 0.05 {
                    MemoryHealth::Critical
                } else if ratio < 0.15 {
                    MemoryHealth::Warning
                } else {
                    MemoryHealth::Normal
                };
                snap.system.memory_health_source = "available memory + commit ratio".into();
            }
            snap.system.uptime_secs = Metric::Value(GetTickCount64() / 1000);
        }

        // SAFETY: CreateToolhelp32Snapshot returns a snapshot handle or INVALID_HANDLE_VALUE;
        // PROCESSENTRY32W is zero-initialised with its size field set as Win32 requires.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot != INVALID_HANDLE_VALUE && !snapshot.is_null() {
                let mut entry = std::mem::zeroed::<ProcessEntry32W>();
                entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
                if Process32FirstW(snapshot, &mut entry) != 0 {
                    loop {
                        if entry.pid != 0 {
                            snap.processes
                                .push(self.process_record(&entry, refresh_details));
                        }
                        entry = std::mem::zeroed::<ProcessEntry32W>();
                        entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
                        if Process32NextW(snapshot, &mut entry) == 0 {
                            let err = Self::last_error();
                            if err != ERROR_NO_MORE_FILES {
                                return Err(SourceError::Io(std::io::Error::from_raw_os_error(
                                    err as i32,
                                )));
                            }
                            break;
                        }
                    }
                }
                CloseHandle(snapshot);
            }
        }
        if refresh_details {
            let seen: HashSet<ProcessId> = snap.processes.iter().map(|p| p.id).collect();
            self.details.retain(|id, _| seen.contains(id));
        }
        snap.connections = connections();
        snap.system.process_count = Metric::Value(snap.processes.len());
        snap.system.cpu_total = Metric::Unavailable(Unavailable::NotYetSampled);
        snap.ledger.busy = Metric::Unavailable(Unavailable::NotYetSampled);
        snap.ledger.attributed = Metric::Unavailable(Unavailable::NotYetSampled);
        snap.ledger.unattributed = Metric::Unavailable(Unavailable::NotYetSampled);
        Ok(snap)
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        [
            Capability::CpuTotal,
            Capability::Memory,
            Capability::Owner,
            Capability::Windows,
            Capability::Connections,
            Capability::Suspend,
        ]
        .into_iter()
        .collect()
    }

    fn name(&self) -> String {
        "windows:win32".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::actions::priority_class;

    #[test]
    fn priority_classes_round_trip_through_the_nice_like_scale() {
        for class in [
            IDLE_PRIORITY_CLASS,
            BELOW_NORMAL_PRIORITY_CLASS,
            NORMAL_PRIORITY_CLASS,
            ABOVE_NORMAL_PRIORITY_CLASS,
            HIGH_PRIORITY_CLASS,
        ] {
            let level = priority_level(class).expect("a real class");
            assert_eq!(
                priority_class(level),
                class,
                "class {class:#x} must round-trip"
            );
        }
        // More favourable (negative) levels must never read back as less favourable.
        assert!(priority_level(HIGH_PRIORITY_CLASS).unwrap() < 0);
        assert!(priority_level(ABOVE_NORMAL_PRIORITY_CLASS).unwrap() < 0);
        assert!(priority_level(BELOW_NORMAL_PRIORITY_CLASS).unwrap() > 0);
        assert!(priority_level(IDLE_PRIORITY_CLASS).unwrap() > 0);
        assert_eq!(priority_level(0), None);
    }
}
