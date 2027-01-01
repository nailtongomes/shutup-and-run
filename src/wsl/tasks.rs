//! The program's copy and its scheduled tasks.

use super::*;

/// The task must not point at a file in Downloads. The .exe is copied next
/// to the data, unless it already runs from there.
pub(crate) fn install_exe_copy(data: &Path) -> WslResult<PathBuf> {
    let current = std::env::current_exe().map_err(|e| err(format!("current exe: {e}")))?;
    let target = data.join("shutup-and-run.exe");
    if current == target {
        return Ok(target);
    }
    match std::fs::copy(&current, &target) {
        Ok(_) => Ok(target),
        // Windows refuses to overwrite a running .exe. The copy already there
        // is then the one the task runs, which is fine for a re-install.
        // On stderr: `internet on --json` prints only its JSON on stdout.
        Err(e) if target.exists() => {
            eprintln!("    kept {} ({e})", target.display());
            Ok(target)
        }
        Err(e) => Err(err(format!("copy to {}: {e}", target.display()))),
    }
}

/// The PowerShell that registers the logon task. `schtasks /Create /SC
/// ONLOGON` needs an administrator even with `/RL LIMITED`, because its
/// trigger is "any user logs on". A trigger tied to one user does not, and
/// `Register-ScheduledTask` can say that. The task runs as the user who
/// installed, which is the user the distribution belongs to, with no
/// elevation, and only while that user is logged on.
///
/// The settings undo defaults meant for a short job: do not start on battery,
/// stop on battery, end after 72 hours. A second run of the task is ignored.
/// A process that ends with an error is started again a minute later, up to
/// 999 times, instead of at the next logon.
///
/// The action is `conhost.exe --headless <exe> wsl serve --background`. The
/// `.exe` is a console program, so started directly it gets a console
/// window, and whoever closes that window kills the worker. Under a headless
/// console host there is no window, and the process still has a console to
/// receive the sign-out and shutdown events on.
///
/// No double quote in the script: it travels as one command-line argument.
/// The quotes around the path are `[char]34`.
#[cfg(test)]
pub(crate) fn task_register_script(exe: &Path) -> String {
    task_script(exe, TASK_NAME, "wsl serve --background")
}

/// The same task under another name, running the .exe with other arguments.
pub(crate) fn task_script(exe: &Path, name: &str, args: &str) -> String {
    let exe = exe.display().to_string().replace('\'', "''");
    format!(
        "$ErrorActionPreference = 'Stop'; \
         $u = $env:USERDOMAIN + '\\' + $env:USERNAME; \
         $q = [char]34; \
         $a = New-ScheduledTaskAction -Execute ($env:WINDIR + '\\System32\\conhost.exe') \
         -Argument ('--headless ' + $q + '{exe}' + $q + ' {args}'); \
         $t = New-ScheduledTaskTrigger -AtLogOn -User $u; \
         $s = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries \
         -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew \
         -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1); \
         Register-ScheduledTask -TaskName '{name}' -Action $a -Trigger $t -Settings $s \
         -RunLevel Limited -Force | Out-Null"
    )
}

pub(super) fn register_task(exe: &Path) -> WslResult<()> {
    register_named_task(exe, TASK_NAME, "wsl serve --background")
}

/// Registers the logon task `name` and starts it now.
/// The task for a machine that only lends its internet connection and
/// that no one logs on to (a virtual machine): at boot, as SYSTEM, with the
/// same action and settings as the logon task. Registering it needs an
/// administrator. SYSTEM has no desktop, so the readings of a person at the
/// PC (presenting, full screen) are missing there, and a missing reading
/// never holds.
pub(crate) fn boot_task_script(exe: &Path, name: &str, args: &str) -> String {
    task_script(exe, name, args)
        .replace(
            "$t = New-ScheduledTaskTrigger -AtLogOn -User $u; ",
            "$t = New-ScheduledTaskTrigger -AtStartup; \
             $p = New-ScheduledTaskPrincipal -UserId 'SYSTEM' -LogonType ServiceAccount -RunLevel Highest; ",
        )
        .replace("-Settings $s -RunLevel Limited -Force", "-Settings $s -Principal $p -Force")
}

/// `boot_task_script`, registered and started.
pub(crate) fn register_boot_task(exe: &Path, name: &str, args: &str) -> WslResult<()> {
    let script = boot_task_script(exe, name, args);
    let out = run(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
        None,
        SHORT,
    )?;
    if !out.ok() {
        return Err(step_failed(
            "registering the boot task (it needs PowerShell as an administrator)",
            &format!("powershell -Command {script}"),
            &out,
        ));
    }
    let out = run("schtasks.exe", &["/Run", "/TN", name], None, SHORT)?;
    if !out.ok() {
        return Err(step_failed(
            "schtasks /Run",
            &format!("schtasks /Run /TN {name}"),
            &out,
        ));
    }
    Ok(())
}

pub(crate) fn register_named_task(exe: &Path, name: &str, args: &str) -> WslResult<()> {
    let script = task_script(exe, name, args);
    let out = run(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
        None,
        SHORT,
    )?;
    if !out.ok() {
        return Err(step_failed(
            "registering the logon task",
            &format!("powershell -Command {script}"),
            &out,
        ));
    }
    let out = run("schtasks.exe", &["/Run", "/TN", name], None, SHORT)?;
    if !out.ok() {
        return Err(step_failed(
            "schtasks /Run",
            &format!("schtasks /Run /TN {name}"),
            &out,
        ));
    }
    Ok(())
}

/// End and delete the logon task. A task that is not there is not an error.
pub(super) fn remove_task() {
    println!("{}", remove_named_task(TASK_NAME));
}

/// What happened, in one line.
pub(crate) fn remove_named_task(name: &str) -> String {
    let _ = run("schtasks.exe", &["/End", "/TN", name], None, SHORT);
    delete_named_task(name)
}

/// Delete the logon task and leave its running process be: for that process
/// itself, which `/End` would end before the `/Delete`.
pub(crate) fn delete_named_task(name: &str) -> String {
    match run("schtasks.exe", &["/Delete", "/F", "/TN", name], None, SHORT) {
        Ok(out) if out.ok() => format!("deleted task {name}"),
        Ok(out) => format!("task {name}: {}", out.one_line()),
        Err(e) => format!("task {name}: {e}"),
    }
}

/// `wsl task register|remove`: step 7 of the install and the first step of
/// the uninstall, alone. It needs no WSL, so a machine without it (CI, a
/// Windows Sandbox) can test the one part that depends on the user's rights.
pub(super) fn task_cli(args: &[String]) -> WslResult<ExitCode> {
    match args.first().map(String::as_str) {
        Some("register") if args.len() == 1 => {
            let data = data_dir();
            std::fs::create_dir_all(&data).map_err(|e| err(format!("{}: {e}", data.display())))?;
            let exe = install_exe_copy(&data)?;
            register_task(&exe)?;
            println!("registered and started task {TASK_NAME}");
            Ok(ExitCode::SUCCESS)
        }
        Some("remove") if args.len() == 1 => {
            remove_task();
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(err("usage: shutup-and-run wsl task register|remove")),
    }
}

// ---------------------------------------------------------------------------
// serve
