//! What the Windows PC around the WSL says: power, network, memory, who is
//! using it. Elsewhere, nothing.

use super::*;

/// The PC's side of the feed. A reading Windows does not give is left out.
pub(crate) fn host_feed(cpu_busy_percent: Option<u64>) -> crate::host::Feed {
    let memory = host_memory();
    let power = host_power();
    crate::host::Feed {
        idle_secs: user_idle_secs(),
        memory_total: memory.map(|(total, _)| total),
        memory_available: memory.map(|(_, available)| available),
        cpus: Some(host_cpus()),
        cpu_busy_percent,
        disk_available: host_disk_available(),
        on_battery: power.0,
        battery_percent: power.1,
        presenting: host_presenting(),
        utc_offset_secs: host_utc_offset_secs(),
        unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_millis() as i64),
        metered: host_metered(),
    }
}

/// On the battery or not, and its charge, from `GetSystemPowerStatus`.
#[cfg(windows)]
pub(super) fn host_power() -> (Option<bool>, Option<u64>) {
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }
    let mut status = SystemPowerStatus::default();
    // SAFETY: one SYSTEM_POWER_STATUS of our own, laid out as documented,
    // written by the call and read only when it succeeded.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return (None, None);
    }
    power_of(
        status.ac_line_status,
        status.battery_flag,
        status.battery_life_percent,
    )
}

#[cfg(not(windows))]
pub(super) fn host_power() -> (Option<bool>, Option<u64>) {
    (None, None)
}

/// `ACLineStatus` 0 is the battery, 1 the mains, 255 unknown. A
/// `BatteryFlag` of 128 is no battery and 255 unknown; a charge of 255 is
/// unknown.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn power_of(ac_line: u8, flag: u8, percent: u8) -> (Option<bool>, Option<u64>) {
    let on_battery = match ac_line {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    };
    let percent = (flag != 128 && flag != 255 && percent <= 100).then_some(u64::from(percent));
    (on_battery, percent)
}

/// `PROCESS_MEMORY_COUNTERS`.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(super) struct MemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[cfg(windows)]
extern "system" {
    pub(super) fn K32GetProcessMemoryInfo(
        process: isize,
        counters: *mut MemoryCounters,
        cb: u32,
    ) -> i32;
}

/// The most memory this process held since it started: its peak working set.
#[cfg(windows)]
pub(crate) fn own_memory_peak() -> Option<u64> {
    extern "system" {
        fn GetCurrentProcess() -> isize;
    }
    let mut counters = MemoryCounters {
        cb: std::mem::size_of::<MemoryCounters>() as u32,
        ..MemoryCounters::default()
    };
    // SAFETY: the struct is our own, sized in its first field as documented
    // and read only after a call that succeeded; the handle is this process's
    // own and needs no closing.
    let read = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    (read != 0).then_some(counters.peak_working_set_size as u64)
}

/// Each process of the PC this user may read: its executable and the memory
/// only it holds (the smaller of its working set and its private bytes).
/// Processes of another user or of the system are skipped.
#[cfg(windows)]
pub(super) fn host_processes() -> Vec<(String, u64)> {
    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        process_id: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_process_id: u32,
        priority: i32,
        flags: u32,
        exe_file: [u16; 260],
    }
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> isize;
        fn CloseHandle(handle: isize) -> i32;
    }
    pub(super) const TH32CS_SNAPPROCESS: u32 = 0x2;
    pub(super) const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    pub(super) const PROCESS_VM_READ: u32 = 0x10;
    let mut out = Vec::new();
    // SAFETY: the snapshot handle is checked and closed; each entry and
    // counter struct is our own, sized in its first field as documented,
    // and read only after a call that succeeded; each process handle is
    // checked and closed.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == -1 || snapshot == 0 {
            return out;
        }
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = std::mem::size_of::<ProcessEntry>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let mut process = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                0,
                entry.process_id,
            );
            if process == 0 {
                process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.process_id);
            }
            if process != 0 {
                let mut counters = MemoryCounters {
                    cb: std::mem::size_of::<MemoryCounters>() as u32,
                    ..MemoryCounters::default()
                };
                if K32GetProcessMemoryInfo(process, &mut counters, counters.cb) != 0 {
                    let len = entry.exe_file.iter().position(|c| *c == 0).unwrap_or(260);
                    let name = String::from_utf16_lossy(&entry.exe_file[..len]);
                    let bytes = counters.working_set_size.min(counters.pagefile_usage) as u64;
                    out.push((name, bytes));
                }
                CloseHandle(process);
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    out
}

#[cfg(not(windows))]
pub(super) fn host_processes() -> Vec<(String, u64)> {
    Vec::new()
}

/// How far the Windows clock is ahead of UTC now, daylight saving included,
/// from `GetTimeZoneInformation`. `lend_hours` is read on this clock, the
/// one the person sees, whatever zone the distribution was given.
#[cfg(windows)]
pub(super) fn host_utc_offset_secs() -> Option<i64> {
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: [u16; 8],
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: [u16; 8],
        daylight_bias: i32,
    }
    extern "system" {
        fn GetTimeZoneInformation(info: *mut TimeZoneInformation) -> u32;
    }
    let mut info = TimeZoneInformation {
        bias: 0,
        standard_name: [0; 32],
        standard_date: [0; 8],
        standard_bias: 0,
        daylight_name: [0; 32],
        daylight_date: [0; 8],
        daylight_bias: 0,
    };
    // SAFETY: one TIME_ZONE_INFORMATION of our own, laid out as documented,
    // written by the call; its answer says which bias applies, or failure.
    let which = unsafe { GetTimeZoneInformation(&mut info) };
    utc_offset_of(which, info.bias, info.standard_bias, info.daylight_bias)
}

#[cfg(not(windows))]
pub(super) fn host_utc_offset_secs() -> Option<i64> {
    None
}

/// UTC = local time + bias, in minutes. The answer of the call says which
/// extra bias is in force: 0 none (no daylight saving), 1 standard, 2
/// daylight; anything else is a failure.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn utc_offset_of(which: u32, bias: i32, standard: i32, daylight: i32) -> Option<i64> {
    let minutes = match which {
        0 => bias,
        1 => bias + standard,
        2 => bias + daylight,
        _ => return None,
    };
    Some(-i64::from(minutes) * 60)
}

/// Whether the network Windows uses now is metered, from
/// `GetNetworkConnectivityHint` (Windows 10 2004 and later). None when the
/// call fails or Windows does not know the cost.
#[cfg(windows)]
pub(super) fn host_metered() -> Option<bool> {
    #[repr(C)]
    #[derive(Default)]
    struct ConnectivityHint {
        level: i32,
        cost: i32,
        approaching_data_limit: u8,
        over_data_limit: u8,
        roaming: u8,
    }
    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetNetworkConnectivityHint(hint: *mut ConnectivityHint) -> i32;
    }
    let mut hint = ConnectivityHint::default();
    // SAFETY: one NL_NETWORK_CONNECTIVITY_HINT of our own, laid out as
    // documented, written by the call and read only when it returned 0.
    if unsafe { GetNetworkConnectivityHint(&mut hint) } != 0 {
        return None;
    }
    metered_of(hint.cost, hint.over_data_limit != 0, hint.roaming != 0)
}

#[cfg(not(windows))]
pub(super) fn host_metered() -> Option<bool> {
    None
}

/// NetworkConnectivityCostHint: 0 unknown, 1 unrestricted, 2 fixed (a plan
/// with a data cap), 3 variable (paid by the byte). Roaming or over the
/// limit is metered whatever the cost says.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn metered_of(cost: i32, over_data_limit: bool, roaming: bool) -> Option<bool> {
    if over_data_limit || roaming {
        return Some(true);
    }
    match cost {
        1 => Some(false),
        2 | 3 => Some(true),
        _ => None,
    }
}

/// Whether the person presents or has a program in full screen, from
/// `SHQueryUserNotificationState`, asked only in a session someone is at.
#[cfg(windows)]
pub(super) fn host_presenting() -> Option<bool> {
    #[link(name = "shell32")]
    extern "system" {
        fn SHQueryUserNotificationState(state: *mut i32) -> i32;
    }
    if !session_active() {
        return Some(false);
    }
    let mut state = 0i32;
    // SAFETY: one i32 of our own for the QUERY_USER_NOTIFICATION_STATE,
    // read only when the call returned S_OK.
    let ok = unsafe { SHQueryUserNotificationState(&mut state) } == 0;
    ok.then(|| presenting_of(state))
}

/// Whether this process's Windows session has someone at its screen:
/// not session 0 (`internet on --at-boot` runs there, as SYSTEM, with no
/// desktop anyone sees) and not a Remote Desktop session left
/// disconnected. Outside one, `SHQueryUserNotificationState` answers
/// "busy" for a screen nobody looks at, and a virtual machine reached by
/// RDP waited for a presentation forever. A state Windows does not give
/// counts as active: the reading is kept.
#[cfg(windows)]
pub(super) fn session_active() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    }
    #[link(name = "wtsapi32")]
    extern "system" {
        fn WTSQuerySessionInformationW(
            server: isize,
            session: u32,
            class: i32,
            buffer: *mut *mut u16,
            bytes: *mut u32,
        ) -> i32;
        fn WTSFreeMemory(memory: *mut core::ffi::c_void);
    }
    pub(super) const WTS_CURRENT_SESSION: u32 = u32::MAX;
    pub(super) const WTS_CONNECT_STATE: i32 = 8;
    let mut session = u32::MAX;
    // SAFETY: one u32 of our own, read only when the call succeeded.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } != 0 && session == 0 {
        return false;
    }
    let mut buffer: *mut u16 = std::ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: Windows allocates the buffer, which holds one
    // WTS_CONNECTSTATE_CLASS (an i32) for this class; it is read only when
    // the call succeeded and is at least that long, and freed with
    // WTSFreeMemory.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            0,
            WTS_CURRENT_SESSION,
            WTS_CONNECT_STATE,
            &mut buffer,
            &mut bytes,
        )
    } != 0;
    if !ok || buffer.is_null() {
        return true;
    }
    let state = (bytes as usize >= std::mem::size_of::<i32>())
        // SAFETY: as above.
        .then(|| unsafe { buffer.cast::<i32>().read_unaligned() });
    // SAFETY: the buffer WTSQuerySessionInformationW gave.
    unsafe { WTSFreeMemory(buffer.cast()) };
    session_state_active(state)
}

/// WTSActive (0), or a state Windows did not give. WTSDisconnected (4)
/// and the rest have no one at the screen.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn session_state_active(state: Option<i32>) -> bool {
    state.is_none_or(|state| state == 0)
}

#[cfg(not(windows))]
pub(super) fn host_presenting() -> Option<bool> {
    None
}

/// QUNS_BUSY (2, a program in full screen), QUNS_RUNNING_D3D_FULL_SCREEN
/// (3, a game or video in exclusive full screen) and QUNS_PRESENTATION_MODE
/// (4). Not QUNS_NOT_PRESENT (1, locked or screen saver: nobody is there),
/// and not QUNS_APP (7), which a Store app in a window can be.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn presenting_of(state: i32) -> bool {
    matches!(state, 2..=4)
}

/// Processor time of the whole PC since boot, in 100 ns units: idle, and
/// everything (kernel, which includes idle, plus user).
#[cfg(windows)]
pub(crate) fn host_cpu_times() -> Option<(u64, u64)> {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    extern "system" {
        fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    }
    let value = |t: &FileTime| (u64::from(t.high) << 32) | u64::from(t.low);
    let (mut idle, mut kernel, mut user) = (
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
    );
    // SAFETY: three FILETIME structs of our own, each two u32 as documented,
    // written by the call and read only when it succeeded.
    let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 };
    ok.then(|| (value(&idle), value(&kernel).wrapping_add(value(&user))))
}

#[cfg(not(windows))]
pub(super) fn host_cpu_times() -> Option<(u64, u64)> {
    None
}

/// How long apart the first two readings of the CPU totals are.
pub(super) const CPU_FIRST_SAMPLE: Duration = Duration::from_secs(1);

/// The CPU use of each host-feed line. It is the difference between two
/// readings of the totals, so the first line waits for a second reading a
/// moment after the first: a first line without it reads as "Windows did not
/// report CPU use" and asks the owner for an authorization nobody needs.
/// `send` returns false when the service is gone.
pub(crate) fn feed_cpu(
    mut read: impl FnMut() -> Option<(u64, u64)>,
    mut sleep: impl FnMut(Duration),
    mut send: impl FnMut(Option<u64>) -> bool,
) {
    let mut before = read();
    sleep(CPU_FIRST_SAMPLE);
    loop {
        let now = read();
        let busy = before.zip(now).and_then(|(a, b)| busy_percent(a, b));
        before = now;
        if !send(busy) {
            break;
        }
        sleep(crate::host::FEED_EVERY);
    }
}

/// From two `(idle, total)` readings: the share of the time between them
/// that the processors were not idle. None when no time passed.
pub(crate) fn busy_percent(before: (u64, u64), now: (u64, u64)) -> Option<u64> {
    let total = now.1.checked_sub(before.1).filter(|total| *total > 0)?;
    let idle = now.0.checked_sub(before.0)?.min(total);
    Some((total - idle) * 100 / total)
}

/// Free bytes, for this user, on the drive that holds the worker's data and
/// its WSL2 disk.
#[cfg(windows)]
pub(super) fn host_disk_available() -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let dir = data_dir();
    let path: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    // SAFETY: a NUL-terminated path and one u64 to fill; the two totals are
    // optional and passed as null. Read only when the call succeeded.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) != 0
    };
    ok.then_some(available)
}

#[cfg(not(windows))]
pub(super) fn host_disk_available() -> Option<u64> {
    None
}

/// Seconds since the last keyboard or mouse input of this session.
#[cfg(windows)]
pub(super) fn user_idle_secs() -> Option<u64> {
    session::idle_secs()
}

#[cfg(not(windows))]
pub(super) fn user_idle_secs() -> Option<u64> {
    None
}
