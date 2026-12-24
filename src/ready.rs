//! Whether a Windows server (`src/native.rs`) comes back by itself and stays
//! awake (0.3.17): automatic logon, sleep, and a restart Windows Update
//! waits for. Read only, a few registry values and one power setting, for
//! `doctor`, `/health` (`windows_attention`) and the monitor's Observation.
//! Nothing here changes the machine.

/// The server starts at logon: with no automatic one, a restart leaves it
/// off until a person signs in.
pub const NO_AUTOLOGON: &str = "WINDOWS_NO_AUTOLOGON";
/// The machine sleeps when nobody touches it, its scripts with it.
pub const SLEEPS: &str = "WINDOWS_SLEEPS";
/// Windows Update waits for a restart, and will choose the time itself.
pub const REBOOT_PENDING: &str = "WINDOWS_REBOOT_PENDING";

pub const CODES: [&str; 3] = [NO_AUTOLOGON, SLEEPS, REBOOT_PENDING];

/// What was read. `None`: Windows did not say, and nothing is claimed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ready {
    pub autologon: Option<bool>,
    /// Seconds idle before it sleeps, plugged in; 0: never, or it cannot.
    pub sleeps_after_secs: Option<u32>,
    pub reboot_pending: Option<bool>,
}

/// One line of the doctor: its name, the code when it is not well, and what
/// was seen.
pub type Line = (&'static str, Option<&'static str>, String);

impl Ready {
    pub fn lines(&self) -> Vec<Line> {
        let mut out: Vec<Line> = Vec::new();
        match self.autologon {
            Some(true) => out.push((
                "autologon",
                None,
                "Windows signs in by itself after a restart".into(),
            )),
            Some(false) => out.push((
                "autologon",
                Some(NO_AUTOLOGON),
                "after a restart this server waits for a person to sign in".into(),
            )),
            None => {}
        }
        match self.sleeps_after_secs {
            Some(0) => out.push(("sleep", None, "Windows does not put it to sleep".into())),
            Some(secs) => out.push((
                "sleep",
                Some(SLEEPS),
                format!("it sleeps after {} idle minutes", secs.div_ceil(60)),
            )),
            None => {}
        }
        match self.reboot_pending {
            Some(true) => out.push((
                "windows-update",
                Some(REBOOT_PENDING),
                "an update waits for a restart".into(),
            )),
            Some(false) => out.push(("windows-update", None, "no restart is waited for".into())),
            None => {}
        }
        out
    }

    /// The codes of what is not well, for `/health`.
    pub fn codes(&self) -> Vec<&'static str> {
        self.lines()
            .into_iter()
            .filter_map(|(_, code, _)| code)
            .collect()
    }
}

#[cfg(not(windows))]
pub fn read() -> Ready {
    Ready::default()
}

#[cfg(windows)]
pub use win::read;

#[cfg(windows)]
mod win {
    use super::Ready;
    use std::ffi::c_void;

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);

    // GUID_SLEEP_SUBGROUP and GUID_STANDBY_TIMEOUT (winnt.h).
    const SLEEP: Guid = Guid(
        0x238c_9fa8,
        0x0aad,
        0x41ed,
        [0x83, 0xf4, 0x97, 0xbe, 0x24, 0x2c, 0x8f, 0x20],
    );
    const STANDBY_AFTER: Guid = Guid(
        0x29f6_c1db,
        0x86da,
        0x48c5,
        [0x9f, 0xdb, 0xf2, 0xb6, 0x7b, 0x1f, 0x44, 0xda],
    );

    type Key = *mut c_void;
    const LOCAL_MACHINE: Key = 0x8000_0002_u32 as i32 as isize as Key;
    const KEY_READ: u32 = 0x2_0019;
    const RRF_RT_REG_SZ: u32 = 0x2;
    const RRF_RT_REG_DWORD: u32 = 0x10;
    const NOT_FOUND: i32 = 2;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            key: Key,
            path: *const u16,
            options: u32,
            access: u32,
            out: *mut Key,
        ) -> i32;
        fn RegCloseKey(key: Key) -> i32;
        fn RegGetValueW(
            key: Key,
            path: *const u16,
            name: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            len: *mut u32,
        ) -> i32;
    }

    #[link(name = "powrprof")]
    extern "system" {
        fn IsPwrSuspendAllowed() -> u8;
        fn PowerGetActiveScheme(root: Key, scheme: *mut *mut Guid) -> u32;
        fn PowerReadACValueIndex(
            root: Key,
            scheme: *const Guid,
            group: *const Guid,
            setting: *const Guid,
            value: *mut u32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// A key of this machine is there. `None`: it could not be asked.
    fn key(path: &str) -> Option<bool> {
        let mut found: Key = std::ptr::null_mut();
        let path = wide(path);
        // SAFETY: a null-terminated path and a place for the key, which is
        // closed once, here.
        let answer =
            unsafe { RegOpenKeyExW(LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut found) };
        match answer {
            0 => {
                unsafe { RegCloseKey(found) };
                Some(true)
            }
            NOT_FOUND => Some(false),
            _ => None,
        }
    }

    /// Winlogon's own switch, text by the book and a number on some machines.
    fn autologon() -> Option<bool> {
        let path = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon");
        let name = wide("AutoAdminLogon");
        let (mut data, mut kind) = ([0u16; 16], 0u32);
        let mut len = std::mem::size_of_val(&data) as u32;
        // SAFETY: null-terminated names, and a buffer of `len` bytes.
        let answer = unsafe {
            RegGetValueW(
                LOCAL_MACHINE,
                path.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_DWORD,
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut len,
            )
        };
        match answer {
            // REG_DWORD is 4; the text is "1" or "0".
            0 if kind == 4 => Some(data[0] != 0),
            0 => Some(data[0] == u16::from(b'1')),
            NOT_FOUND => Some(false),
            _ => None,
        }
    }

    fn sleeps_after_secs() -> Option<u32> {
        // SAFETY: no arguments.
        if unsafe { IsPwrSuspendAllowed() } == 0 {
            return Some(0);
        }
        let mut scheme: *mut Guid = std::ptr::null_mut();
        let mut value = 0u32;
        // SAFETY: Windows allocates the scheme, freed once here; the rest
        // are constants and a place for one number.
        unsafe {
            if PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) != 0 || scheme.is_null() {
                return None;
            }
            let answer = PowerReadACValueIndex(
                std::ptr::null_mut(),
                scheme,
                &SLEEP,
                &STANDBY_AFTER,
                &mut value,
            );
            LocalFree(scheme.cast());
            (answer == 0).then_some(value)
        }
    }

    fn reboot_pending() -> Option<bool> {
        let keys = [
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
        ]
        .map(key);
        if keys.contains(&Some(true)) {
            return Some(true);
        }
        keys.contains(&Some(false)).then_some(false)
    }

    pub fn read() -> Ready {
        Ready {
            autologon: autologon(),
            sleeps_after_secs: sleeps_after_secs(),
            reboot_pending: reboot_pending(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_well_has_a_code_and_what_is_unknown_says_nothing() {
        let well = Ready {
            autologon: Some(true),
            sleeps_after_secs: Some(0),
            reboot_pending: Some(false),
        };
        assert_eq!((well.codes().len(), well.lines().len()), (0, 3));
        let ill = Ready {
            autologon: Some(false),
            sleeps_after_secs: Some(1800),
            reboot_pending: Some(true),
        };
        assert_eq!(ill.codes(), CODES);
        assert!(ill.lines()[1].2.contains("30 idle minutes"));
        assert!(Ready::default().lines().is_empty());
    }

    /// Windows answers all three on any machine, the CI's included.
    #[cfg(windows)]
    #[test]
    fn windows_says() {
        let seen = read();
        println!("{seen:?}");
        assert!(seen.autologon.is_some(), "{seen:?}");
        assert!(seen.sleeps_after_secs.is_some(), "{seen:?}");
        assert!(seen.reboot_pending.is_some(), "{seen:?}");
    }
}
