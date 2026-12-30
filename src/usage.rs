//! What this service, and the program that shows a Windows server's desktop,
//! take from the machine (0.4.2): `own_use` in `GET /health`. The owner of a
//! small VM asks it before opening the screen beside three browsers.
//!
//! Read from the system's own process list, which any user may read, every
//! 30 seconds, and every 5 while the desktop is open. Only figures come out:
//! no process name, no path.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The programs that serve a desktop by VNC (`src/desktop.rs`): TightVNC,
/// the one `install.ps1` puts in, and what else may answer on port 5900.
#[cfg(any(windows, test))]
const REMOTE: [&str; 5] = [
    "tvnserver.exe",
    "winvnc.exe",
    "winvnc4.exe",
    "vncserver.exe",
    "vncserverui.exe",
];
const SCREEN_EVERY: Duration = Duration::from_secs(5);
/// A screen closed sooner says nothing of what one costs.
const SCREEN_LEAST: Duration = Duration::from_secs(10);
/// Where the last screen's figures are kept, to be known after a restart.
const SCREEN_META: &str = "screen_use_v1";

/// CPU time since its programs started, and the memory only they hold.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Spent {
    cpu_ns: u64,
    memory: u64,
}

/// The machine's counters at one moment. What cannot be read is `None`.
#[derive(Clone, Copy, Debug)]
struct Reading {
    at: Instant,
    service: Spent,
    remote: Option<Spent>,
    /// Every processor's busy time, added up. Windows only: Linux has a load.
    busy_ns: Option<u64>,
    /// Bytes in and out of the interface that leads to the internet.
    network: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Use {
    memory_bytes: u64,
    cpu_cores: f64,
}

/// Between two readings.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rates {
    service: Use,
    remote: Option<Use>,
    busy_cores: Option<f64>,
    network_per_sec: Option<u64>,
}

/// The last time the desktop was open: the most memory the two held, the
/// CPU they took on average and at most, and what went to the browser.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Screen {
    ended_at: i64,
    secs: u64,
    memory_bytes: u64,
    cpu_cores: f64,
    cpu_cores_peak: f64,
    sent_bytes: u64,
}

fn cores(ns: u64, secs: f64) -> f64 {
    (ns as f64 / 1e9 / secs * 1000.0).round() / 1000.0
}

/// `None` when too little time passed to divide by.
fn rates(was: &Reading, now: &Reading) -> Option<Rates> {
    let secs = now.at.duration_since(was.at).as_secs_f64();
    if secs < 0.5 {
        return None;
    }
    // A program that started again counts from zero: nothing, not a jump.
    let used = |was: Spent, now: Spent| Use {
        memory_bytes: now.memory,
        cpu_cores: cores(now.cpu_ns.saturating_sub(was.cpu_ns), secs),
    };
    Some(Rates {
        service: used(was.service, now.service),
        remote: now.remote.map(|n| used(was.remote.unwrap_or(n), n)),
        busy_cores: was
            .busy_ns
            .zip(now.busy_ns)
            .map(|(was, now)| cores(now.saturating_sub(was), secs)),
        network_per_sec: was
            .network
            .zip(now.network)
            .map(|(was, now)| (now.saturating_sub(was) as f64 / secs) as u64),
    })
}

#[derive(Default)]
struct Seen {
    last: Option<Reading>,
    rates: Option<Rates>,
    open: u32,
    screen: Option<Screen>,
}

#[derive(Default)]
pub(crate) struct Meter(Mutex<Seen>);

impl Meter {
    /// One reading, against the one before.
    pub(crate) fn tick(&self) {
        let Some(now) = read() else { return };
        let mut seen = self.0.lock().expect("usage");
        match seen.last {
            Some(was) => {
                if let Some(rates) = rates(&was, &now) {
                    seen.rates = Some(rates);
                    seen.last = Some(now);
                }
            }
            None => seen.last = Some(now),
        }
    }

    /// The processors in use, in cores: what a Windows server has for a load.
    pub(crate) fn busy_cores(&self) -> Option<f64> {
        self.0.lock().expect("usage").rates?.busy_cores
    }

    pub(crate) fn network_per_sec(&self) -> Option<u64> {
        self.0.lock().expect("usage").rates?.network_per_sec
    }

    /// `own_use` of `GET /health`; `null` before two readings.
    pub(crate) fn health(&self) -> Value {
        let seen = self.0.lock().expect("usage");
        seen.rates.map_or(Value::Null, |rates| {
            let now = rates.service;
            json!({
                "service": {
                    "memory_bytes": now.memory_bytes,
                    "cpu_cores": now.cpu_cores,
                    // 0.4.13: since the process started.
                    "memory_peak_bytes": own_peak().map(|peak| peak.max(now.memory_bytes)),
                },
                "remote": rates.remote,
                "screens_open": seen.open,
                "last_screen": seen.screen,
            })
        })
    }

    /// What an earlier process kept of the last screen.
    pub(crate) fn load(&self, store: &crate::store::Store) {
        let kept = store.meta(SCREEN_META).ok().flatten();
        self.0.lock().expect("usage").screen =
            kept.and_then(|text| serde_json::from_str(&text).ok());
    }
}

/// Runs `shown`, a desktop open to somebody, and measures the two programs
/// meanwhile. `sent` counts what went to the browser.
pub(crate) async fn while_open(
    launcher: &Arc<crate::launcher::Launcher>,
    sent: &AtomicU64,
    shown: impl std::future::Future<Output = ()>,
) {
    let meter = &launcher.usage;
    let first = read();
    meter.0.lock().expect("usage").open += 1;
    let mut peak = Use {
        memory_bytes: 0,
        cpu_cores: 0.0,
    };
    let mut last = first;
    {
        let measured = async {
            loop {
                tokio::time::sleep(SCREEN_EVERY).await;
                let Some(now) = read() else { continue };
                if let Some(both) = last.and_then(|was| both(&was, &now)) {
                    peak.memory_bytes = peak.memory_bytes.max(both.memory_bytes);
                    peak.cpu_cores = peak.cpu_cores.max(both.cpu_cores);
                }
                last = Some(now);
            }
        };
        tokio::select! {
            _ = shown => {}
            () = measured => {}
        }
    }
    meter.0.lock().expect("usage").open -= 1;
    let (Some(first), Some(last)) = (first, last) else {
        return;
    };
    let Some(all) = both(&first, &last).filter(|_| last.at - first.at >= SCREEN_LEAST) else {
        return;
    };
    let screen = Screen {
        ended_at: launcher.now(),
        secs: first.at.elapsed().as_secs(),
        memory_bytes: peak.memory_bytes,
        cpu_cores: all.cpu_cores,
        cpu_cores_peak: peak.cpu_cores,
        sent_bytes: sent.load(Ordering::Relaxed),
    };
    meter.0.lock().expect("usage").screen = Some(screen);
    if let Ok(text) = serde_json::to_string(&screen) {
        let _ = launcher.store().worker_meta(SCREEN_META, &text);
    }
}

/// The service and the desktop's program together.
fn both(was: &Reading, now: &Reading) -> Option<Use> {
    let rates = rates(was, now)?;
    let remote = rates.remote.unwrap_or(Use {
        memory_bytes: 0,
        cpu_cores: 0.0,
    });
    Some(Use {
        memory_bytes: rates.service.memory_bytes + remote.memory_bytes,
        cpu_cores: cores(
            ((rates.service.cpu_cores + remote.cpu_cores) * 1e9) as u64,
            1.0,
        ),
    })
}

/// One program of the machine's list.
#[cfg(any(windows, test))]
struct Program {
    id: u32,
    name: String,
    spent: Spent,
}

/// This process, and every program that shows the desktop, from the list.
#[cfg(any(windows, test))]
fn sort(programs: impl IntoIterator<Item = Program>, own: u32) -> (Spent, Option<Spent>) {
    let (mut service, mut remote) = (Spent::default(), None::<Spent>);
    for program in programs {
        if program.id == own {
            service = program.spent;
        } else if REMOTE.iter().any(|r| r.eq_ignore_ascii_case(&program.name)) {
            let all = remote.get_or_insert_with(Spent::default);
            all.cpu_ns += program.spent.cpu_ns;
            all.memory += program.spent.memory;
        }
    }
    (service, remote)
}

/// The most memory this process held since it started, for the person who
/// decides how much of the machine to leave to it: what `VmHWM` says, and
/// Windows' peak working set.
#[cfg(target_os = "linux")]
fn own_peak() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kib * 1024)
}

#[cfg(windows)]
fn own_peak() -> Option<u64> {
    crate::wsl::own_memory_peak()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn own_peak() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn read() -> Option<Reading> {
    let (cpu_secs, memory) = crate::diagnostics::own_process()?;
    Some(Reading {
        at: Instant::now(),
        service: Spent {
            cpu_ns: (cpu_secs * 1e9) as u64,
            memory,
        },
        remote: None,
        busy_ns: None,
        network: None,
    })
}

#[cfg(windows)]
fn read() -> Option<Reading> {
    let (service, remote) = sort(windows::programs()?, std::process::id());
    Some(Reading {
        at: Instant::now(),
        service,
        remote,
        busy_ns: crate::wsl::host_cpu_times().map(|(idle, all)| all.saturating_sub(idle) * 100),
        network: windows::network_bytes(),
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read() -> Option<Reading> {
    None
}

#[cfg(windows)]
mod windows {
    use super::{Program, Spent};
    use std::ffi::c_void;

    const PROCESSES: u32 = 5;
    const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    /// A machine with more than this to list is not measured.
    const MOST: usize = 16 << 20;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Text {
        bytes: u16,
        room: u16,
        at: *const u16,
    }

    /// `SYSTEM_PROCESS_INFORMATION`, up to what is read of it. Its times are
    /// in 100 ns; its memory is the figure Task Manager shows.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Entry {
        next: u32,
        threads: u32,
        private_working_set: i64,
        hard_faults: u32,
        most_threads: u32,
        cycles: u64,
        created: i64,
        user: i64,
        kernel: i64,
        name: Text,
        priority: i32,
        id: usize,
    }

    /// `MIB_IF_ROW2`. Only the index goes in; only the octets are read.
    #[repr(C)]
    struct Interface {
        luid: u64,
        index: u32,
        guid: [u8; 16],
        names: [u16; 514],
        addresses: [u8; 68],
        kinds: [u32; 7],
        flags: u8,
        states: [u32; 3],
        network: [u8; 16],
        connection: u32,
        speeds: [u64; 2],
        received: u64,
        received_more: [u64; 8],
        sent: u64,
        sent_more: [u64; 8],
    }
    const _: () = assert!(std::mem::size_of::<Interface>() == 1352);
    const _: () = assert!(std::mem::offset_of!(Interface, received) == 1208);
    const _: () = assert!(std::mem::offset_of!(Interface, sent) == 1280);

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQuerySystemInformation(what: u32, out: *mut c_void, len: u32, needed: *mut u32)
            -> i32;
    }
    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetBestInterface(address: u32, index: *mut u32) -> u32;
        fn GetIfEntry2(row: *mut Interface) -> u32;
    }

    pub fn programs() -> Option<Vec<Program>> {
        let mut len = 512 << 10;
        // Of u64, so that every entry is aligned as the system wrote it.
        let buffer = loop {
            let mut buffer = vec![0u64; len / 8];
            let mut needed = 0;
            // SAFETY: the buffer is `len` bytes long, and `needed` a number.
            let status = unsafe {
                NtQuerySystemInformation(
                    PROCESSES,
                    buffer.as_mut_ptr().cast(),
                    len as u32,
                    &mut needed,
                )
            };
            match status {
                0 => break buffer,
                LENGTH_MISMATCH if len < MOST => len *= 2,
                _ => return None,
            }
        };
        let start = buffer.as_ptr().cast::<u8>();
        let end = buffer.len() * 8;
        let mut out = Vec::new();
        let mut at = 0;
        while at + std::mem::size_of::<Entry>() <= end {
            // SAFETY: inside the buffer, just checked; read as plain numbers.
            let entry = unsafe { start.add(at).cast::<Entry>().read_unaligned() };
            let text = entry.name.at as usize;
            let bytes = entry.name.bytes as usize;
            // The idle process has no name; every other's is in the buffer.
            let inside = text >= start as usize && text + bytes <= start as usize + end;
            let name = if bytes > 0 && inside {
                // SAFETY: inside the buffer, just checked.
                String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(entry.name.at, bytes / 2)
                })
            } else {
                String::new()
            };
            out.push(Program {
                id: entry.id as u32,
                name,
                spent: Spent {
                    cpu_ns: (entry.user.max(0) + entry.kernel.max(0)) as u64 * 100,
                    memory: entry.private_working_set.max(0) as u64,
                },
            });
            if entry.next == 0 {
                break;
            }
            at += entry.next as usize;
        }
        Some(out)
    }

    /// Of the interface a packet to the internet would leave by. The address
    /// is only looked up in this machine's routes: nothing is sent.
    pub fn network_bytes() -> Option<u64> {
        let mut index = 0;
        // SAFETY: a number to write to.
        if unsafe { GetBestInterface(u32::from_ne_bytes([1, 1, 1, 1]), &mut index) } != 0 {
            return None;
        }
        // SAFETY: a row of plain numbers, for which zero is a value.
        let mut row: Interface = unsafe { std::mem::zeroed() };
        row.index = index;
        // SAFETY: a whole row, its size checked above, with the index set.
        (unsafe { GetIfEntry2(&mut row) } == 0).then(|| row.received.saturating_add(row.sent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(at: Instant, cpu_ms: u64, remote_ms: Option<u64>, busy_ms: u64) -> Reading {
        let spent = |ms: u64| Spent {
            cpu_ns: ms * 1_000_000,
            memory: 10 << 20,
        };
        Reading {
            at,
            service: spent(cpu_ms),
            remote: remote_ms.map(spent),
            busy_ns: Some(busy_ms * 1_000_000),
            network: Some(busy_ms * 1000),
        }
    }

    #[test]
    fn two_readings_make_cores_and_bytes_a_second() {
        let at = Instant::now();
        let was = reading(at, 1_000, Some(500), 10_000);
        let now = reading(at + Duration::from_secs(10), 1_100, Some(3_000), 25_000);
        let r = rates(&was, &now).unwrap();
        assert_eq!(r.service.cpu_cores, 0.01);
        assert_eq!(r.remote.unwrap().cpu_cores, 0.25);
        assert_eq!(r.busy_cores, Some(1.5));
        assert_eq!(r.network_per_sec, Some(1_500_000));
        let all = both(&was, &now).unwrap();
        assert_eq!((all.memory_bytes, all.cpu_cores), (20 << 20, 0.26));
        // Too close to divide by, a program that started again, and one that
        // was not there before: no jump.
        assert!(rates(&was, &was).is_none());
        let again = reading(at + Duration::from_secs(10), 5, Some(3), 9_000);
        let r = rates(&was, &again).unwrap();
        assert_eq!((r.service.cpu_cores, r.busy_cores), (0.0, Some(0.0)));
        let was = Reading {
            remote: None,
            ..was
        };
        assert_eq!(rates(&was, &now).unwrap().remote.unwrap().cpu_cores, 0.0);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn the_services_peak_is_read_and_never_below_what_it_holds_now() {
        let peak = own_peak().unwrap();
        assert!((1 << 20..1 << 40).contains(&peak), "{peak}");
        let meter = Meter::default();
        meter.tick();
        std::thread::sleep(Duration::from_millis(600));
        meter.tick();
        let own = &meter.health()["service"];
        assert!(
            own["memory_peak_bytes"].as_u64().unwrap() >= own["memory_bytes"].as_u64().unwrap()
        );
    }

    #[test]
    fn the_desktops_programs_are_added_up_and_the_rest_left_out() {
        let program = |id, name: &str, memory| Program {
            id,
            name: name.to_string(),
            spent: Spent { cpu_ns: 1, memory },
        };
        let list = [
            program(7, "shutup-and-run.exe", 9),
            program(8, "TVNServer.exe", 3),
            program(9, "tvnserver.exe", 4),
            program(10, "chrome.exe", 900),
        ];
        let (service, remote) = sort(list, 7);
        assert_eq!(service.memory, 9);
        assert_eq!(
            remote,
            Some(Spent {
                cpu_ns: 2,
                memory: 7
            })
        );
        assert_eq!(sort([program(7, "a.exe", 1)], 7).1, None);
    }

    /// On the machine itself: what CI's Windows and Linux jobs run.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn this_process_is_read_on_this_machine() {
        let first = read().expect("a reading");
        let busy = Instant::now();
        while busy.elapsed() < Duration::from_millis(700) {
            std::hint::black_box((0..1000u64).sum::<u64>());
        }
        let now = read().expect("a reading");
        let rates = rates(&first, &now).expect("rates");
        println!("this process: {rates:?}");
        assert!(rates.service.memory_bytes > 1 << 20, "{rates:?}");
        assert!(rates.service.cpu_cores > 0.1, "{rates:?}");
        if cfg!(windows) {
            assert!(rates.busy_cores.is_some_and(|c| c > 0.1), "{rates:?}");
            assert!(now.network.is_some_and(|b| b > 0), "{now:?}");
        }
    }
}
