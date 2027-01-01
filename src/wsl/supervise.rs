//! The supervisor: the service inside WSL kept up, its log, and the end of
//! the session.

use super::*;

pub(super) fn serve_cli(args: &[String]) -> WslResult<ExitCode> {
    let flags = parse_flags(args, &[], &["--background"])?;
    let background = flags.has("--background");
    let data = data_dir();
    std::fs::create_dir_all(&data).map_err(|e| err(format!("{}: {e}", data.display())))?;
    // One supervisor per machine. A second one would only fight over the
    // service inside the distribution, so it says so and leaves.
    let _lock = crate::lock::acquire(&data.join(SUPERVISOR_LOCK)).map_err(err)?;
    let log = Logger::open(&log_path(), !background)?;
    stop_jobs_when_the_session_ends(&log);
    log.line(&format!(
        "supervisor {} starting; distribution {DISTRO}",
        env!("CARGO_PKG_VERSION")
    ));
    let mut wait = RESTART_MIN;
    loop {
        let started = Instant::now();
        // What the page changed since the last start is copied to the
        // Windows side here, for a reset to put back.
        let _ = refresh_host_backup();
        let reason = match run_service(&log) {
            Ok(code) => {
                log.line(&format!("service exited with {code:?}"));
                format!("service exited with {code:?}")
            }
            Err(e) => {
                log.line(&format!("service could not start: {e}"));
                format!("service could not start: {e}")
            }
        };
        // The service is gone, so its last status line is no longer true.
        // A later line from the next start replaces this.
        if let Err(e) = crate::status::write_atomic(
            &data_dir().join("status.json"),
            &crate::status::failed_bytes(&reason),
        ) {
            log.line(&format!("status file: {e}"));
        }
        // A service that stayed up for a while gets a quick restart. One that
        // dies at once backs off, so a broken config does not spin.
        wait = if started.elapsed() > RESTART_MAX {
            RESTART_MIN
        } else {
            (wait * 2).min(RESTART_MAX)
        };
        log.line(&format!("restarting in {}s", wait.as_secs()));
        std::thread::sleep(wait);
    }
}

/// One run of the service. Its output goes to the log as it is written.
pub(super) fn run_service(log: &Logger) -> WslResult<Option<i32>> {
    let args = wsl_exec_args(&[INNER_SERVE]);
    let mut command = Command::new("wsl.exe");
    command
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut command);
    let mut child = command.spawn().map_err(|e| err(format!("wsl.exe: {e}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // What only Windows knows goes down the service's stdin: one line every
    // ten seconds. The thread ends when the service does and the pipe breaks.
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            feed_cpu(host_cpu_times, std::thread::sleep, |busy| {
                let feed = host_feed(busy);
                // Only while the PC's memory is tight: a look at every
                // process is a few milliseconds, and the list is the
                // person's business otherwise.
                let programs = match (feed.memory_total, feed.memory_available) {
                    (Some(total), Some(available)) if crate::memory::tight(total, available) => {
                        crate::memory::top_programs(host_processes())
                    }
                    _ => Vec::new(),
                };
                let line = crate::host::line_with(&feed, &programs);
                stdin.write_all(line.as_bytes()).is_ok() && stdin.flush().is_ok()
            });
        });
    }
    let a = log.clone();
    let b = log.clone();
    let t1 = std::thread::spawn(move || pump(stdout, &a));
    let t2 = std::thread::spawn(move || pump(stderr, &b));
    let status = child.wait().map_err(|e| err(format!("wsl.exe: {e}")))?;
    let _ = t1.join();
    let _ = t2.join();
    // No service, so nothing it started is being watched any more.
    JOBS_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    Ok(status.code())
}

pub(super) fn pump<R: Read>(reader: Option<R>, log: &Logger) {
    let Some(reader) = reader else { return };
    let mut reader = std::io::BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        match std::io::BufRead::read_line(&mut reader, &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = line.trim_end_matches(['\r', '\n']);
                if let Some(json) = crate::status::status_json_from_log(text) {
                    publish_host_status(json);
                }
                log.raw(text);
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Logger {
    pub(super) file: std::sync::Arc<std::sync::Mutex<std::fs::File>>,
    pub(super) echo: bool,
}

impl Logger {
    pub(crate) fn open(path: &Path, echo: bool) -> WslResult<Self> {
        rotate(path);
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            // A log of this user's own: servers' names and addresses.
            options.mode(0o600);
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        let file = options
            .open(path)
            .map_err(|e| err(format!("{}: {e}", path.display())))?;
        Ok(Self {
            file: std::sync::Arc::new(std::sync::Mutex::new(file)),
            echo,
        })
    }

    pub(super) fn line(&self, text: &str) {
        self.raw(&format!("supervisor: {text}"));
    }

    pub(crate) fn raw(&self, text: &str) {
        if self.echo {
            println!("{text}");
        }
        if let Ok(mut file) = self.file.lock() {
            let _ = writeln!(file, "{} {text}", stamp());
        }
    }
}

/// `supervisor.log` over 10 MiB becomes `supervisor.log.1`, replacing the
/// last one. Two files, so the log cannot fill the disk.
pub(super) fn rotate(path: &Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > LOG_ROTATE_BYTES {
            let old = path.with_extension("log.1");
            let _ = std::fs::rename(path, old);
        }
    }
}

pub(super) fn stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

/// Every child is `wsl.exe`, `schtasks.exe` or `powershell.exe`: console
/// programs. Their output is piped, so they need no console, and without
/// this flag Windows gives a console program that has none a new window.
/// That window was the worker: closing it killed the service.
#[cfg(windows)]
pub(super) fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(super) fn no_window(_command: &mut Command) {}

pub(super) static SESSION_LOG: std::sync::OnceLock<Logger> = std::sync::OnceLock::new();

/// Whether the service last said a job holds a slot. Kept from its status
/// line, so the answer to "may Windows shut down?" costs nothing: no call
/// into WSL or Docker from a window message.
pub(super) static JOBS_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// True when a status document says a job is running.
pub(crate) fn jobs_running_in(status_json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(status_json).is_ok_and(|doc| {
        doc["slots_used"].as_u64().unwrap_or(0) > 0
            || doc["job_ids"].as_array().is_some_and(|ids| !ids.is_empty())
    })
}

/// What Windows shows beside the program's name when it holds a shutdown.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn block_reason() -> &'static str {
    match crate::hints::lang() {
        crate::hints::Lang::Pt => {
            "Há uma tarefa em execução neste PC. Ela será interrompida se você desligar agora."
        }
        crate::hints::Lang::En => {
            "A job is running on this PC. It will be interrupted if you shut down now."
        }
    }
}

/// The session is really ending and Windows gives about five seconds. They
/// are spent on the jobs: stop the service, SIGTERM to each container, three
/// seconds, kill. Their rows are closed as `interrupted` at the next start.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn session_is_ending() {
    if let Some(log) = SESSION_LOG.get() {
        log.line("the session is ending; stopping the jobs");
    }
    let _ = sh_in_distro(&graceful_stop_script(3), None, Duration::from_secs(8));
    mark_stopped();
}

/// Sign-out, shutdown and restart. Windows asks every program with a window
/// first (`WM_QUERYENDSESSION`); a program that says no, with a reason, is
/// listed on the "this app is preventing shutdown" screen, where the person
/// cancels or shuts down anyway. The supervisor says no only while a job is
/// running, and stops nothing until the session is really ending, so a
/// cancelled shutdown costs no job. "Shut down anyway", a forced shutdown and
/// a power cut end the jobs: nothing here can prevent those.
///
/// The window is never shown. It has to be a top-level one, because a
/// message-only window is not asked. Once user32 is loaded Windows no longer
/// sends the console's logoff and shutdown events to this process, so the
/// console handler below is left with a closed console only.
#[cfg(windows)]
pub(super) mod session {
    use super::{block_reason, session_is_ending, JOBS_RUNNING, SESSION_LOG};
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;

    type Hwnd = *mut c_void;
    type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

    #[repr(C)]
    struct WndClassW {
        style: u32,
        wnd_proc: Option<WndProc>,
        cls_extra: i32,
        wnd_extra: i32,
        instance: *mut c_void,
        icon: *mut c_void,
        cursor: *mut c_void,
        background: *mut c_void,
        menu_name: *const u16,
        class_name: *const u16,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: [i32; 2],
        private: u32,
    }

    #[repr(C)]
    struct LastInputInfo {
        size: u32,
        time: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: *mut c_void,
            instance: *mut c_void,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn ShutdownBlockReasonCreate(hwnd: Hwnd, reason: *const u16) -> i32;
        fn ShutdownBlockReasonDestroy(hwnd: Hwnd) -> i32;
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }

    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetTickCount() -> u32;
    }

    pub(super) const WM_QUERYENDSESSION: u32 = 0x0011;
    pub(super) const WM_ENDSESSION: u32 = 0x0016;

    pub(super) fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn log(line: &str) {
        if let Some(log) = SESSION_LOG.get() {
            log.line(line);
        }
    }

    pub fn idle_secs() -> Option<u64> {
        let mut info = LastInputInfo {
            size: std::mem::size_of::<LastInputInfo>() as u32,
            time: 0,
        };
        // SAFETY: the struct is the documented LASTINPUTINFO with its size
        // set. Both values are milliseconds since boot that wrap together.
        unsafe {
            (GetLastInputInfo(&mut info) != 0)
                .then(|| u64::from(GetTickCount().wrapping_sub(info.time)) / 1000)
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        match msg {
            WM_QUERYENDSESSION => {
                if JOBS_RUNNING.load(Ordering::SeqCst) {
                    let reason = wide(block_reason());
                    ShutdownBlockReasonCreate(hwnd, reason.as_ptr());
                    log(
                        "Windows asked to end the session while a job runs: asked the person first",
                    );
                    0
                } else {
                    ShutdownBlockReasonDestroy(hwnd);
                    1
                }
            }
            WM_ENDSESSION => {
                if wparam == 0 {
                    // The person cancelled. Nothing was stopped.
                    ShutdownBlockReasonDestroy(hwnd);
                    log("the shutdown was cancelled; the jobs go on");
                } else {
                    session_is_ending();
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    /// Runs the window on a thread of its own. A PC where the window cannot
    /// be made (no interactive desktop) goes on without the question.
    pub fn watch() {
        std::thread::spawn(|| {
            let name = wide("shutup-and-run");
            // SAFETY: the class and the window live on this thread, whose
            // loop runs for the whole process; every pointer passed outlives
            // the call that takes it, and `wnd_proc` is a plain function.
            unsafe {
                let instance = GetModuleHandleW(std::ptr::null());
                let class = WndClassW {
                    style: 0,
                    wnd_proc: Some(wnd_proc),
                    cls_extra: 0,
                    wnd_extra: 0,
                    instance,
                    icon: std::ptr::null_mut(),
                    cursor: std::ptr::null_mut(),
                    background: std::ptr::null_mut(),
                    menu_name: std::ptr::null(),
                    class_name: name.as_ptr(),
                };
                RegisterClassW(&class);
                // No WS_VISIBLE and never a ShowWindow: it is not on screen
                // and not on the taskbar.
                let hwnd = CreateWindowExW(
                    0,
                    name.as_ptr(),
                    name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    instance,
                    std::ptr::null_mut(),
                );
                if hwnd.is_null() {
                    log("no hidden window: a shutdown will not ask before ending a job");
                    return;
                }
                let mut msg: Msg = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&msg);
                }
            }
        });
    }
}

#[cfg(windows)]
pub(super) fn stop_jobs_when_the_session_ends(log: &Logger) {
    extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    unsafe extern "system" fn handler(event: u32) -> i32 {
        const CTRL_CLOSE: u32 = 2;
        const CTRL_LOGOFF: u32 = 5;
        const CTRL_SHUTDOWN: u32 = 6;
        if !matches!(event, CTRL_CLOSE | CTRL_LOGOFF | CTRL_SHUTDOWN) {
            // Ctrl+C in a terminal: the default, which ends the supervisor.
            return 0;
        }
        session_is_ending();
        1
    }
    let _ = SESSION_LOG.set(log.clone());
    // SAFETY: the handler is a plain function that lives for the whole
    // process, and it only reads a OnceLock and starts a child process.
    unsafe {
        SetConsoleCtrlHandler(Some(handler), 1);
    }
    session::watch();
}

#[cfg(not(windows))]
pub(super) fn stop_jobs_when_the_session_ends(log: &Logger) {
    let _ = SESSION_LOG.set(log.clone());
}

// ---------------------------------------------------------------------------
// start, stop, logs, uninstall
