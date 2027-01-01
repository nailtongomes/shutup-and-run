use super::*;

#[test]
fn an_address_a_person_gives_is_any_one_but_a_login() {
    for good in [
        "https://scripts.example.com/rpa/x.py",
        "http://192.0.2.7:8080/a%20b.bat?sig=a%2Fb&e=1",
        "https://scripts.example.com/download?id=7",
    ] {
        assert!(AnyUrl::parse(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "x.py",
        "C:/robos/x.py",
        "file:///C:/robos/x.py",
        "ftp://scripts.example.com/x.py",
        "https://user:pass@scripts.example.com/x.py",
        "https://scripts.example.com/x y.py",
        "https://scripts.example.com/x.py#top",
    ] {
        assert!(AnyUrl::parse(bad).is_err(), "{bad}");
    }
    let signed = AnyUrl::parse("https://a.example/m%C3%AAs%201.py?sig=s3cret").unwrap();
    assert_eq!(signed.file(), "mês 1.py");
    assert!(!signed.shown().contains("s3cret"));
}

#[test]
fn a_web_page_is_not_a_script() {
    for page in ["<!DOCTYPE html>", "\u{feff} \n<html lang=pt>"] {
        assert!(is_web_page(page.as_bytes()), "{page}");
    }
    for script in ["print('<html>')", "@echo off", "MZ\u{0}"] {
        assert!(!is_web_page(script.as_bytes()), "{script}");
    }
}

#[test]
fn an_address_is_canonical_https_with_a_known_extension() {
    let script = parse("https://scripts.example.com/rpa/nfe.py").unwrap();
    assert_eq!(script.url, "https://scripts.example.com/rpa/nfe.py");
    assert_eq!(script.extension, "py");
    assert_eq!(script.sha256, None);
    let pin = "a".repeat(64);
    let pinned = parse(&format!("https://h.example/a/b.PS1#sha256={pin}")).unwrap();
    assert_eq!(pinned.extension, "ps1");
    assert_eq!(pinned.sha256.as_deref(), Some(pin.as_str()));
    assert!(parse("http://127.0.0.1:8000/x.cmd").is_ok());
    for wrong in [
        "",
        "http://scripts.example.com/a.py",
        "ftp://scripts.example.com/a.py",
        "https://Scripts.example.com/a.py",
        "https://scripts.example.com/a/../b.py",
        "https://scripts.example.com/a/%2e%2e/b.py",
        "https://scripts.example.com/a.py?token=x",
        "https://user:pw@scripts.example.com/a.py",
        "https://scripts.example.com/a b.py",
        "https://scripts.example.com\\a.py",
        "https://scripts.example.com/a.sh",
        "https://scripts.example.com/",
        "https://scripts.example.com//a.py",
        "https://scripts.example.com/a.py#top",
        "https://scripts.example.com/a.py#sha256=ABC",
        "https://scripts.example.com:443/a.py",
    ] {
        assert!(parse(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn the_allowlist_takes_a_folder_or_one_address_and_nothing_beside_them() {
    let list = vec![
        "https://scripts.example.com/rpa/".to_string(),
        "https://other.example.com/one.ps1".to_string(),
    ];
    let ok = |url: &str| allowed(&parse(url).unwrap(), &list);
    assert!(ok("https://scripts.example.com/rpa/nfe.py"));
    assert!(ok("https://scripts.example.com/rpa/sub/nfe.py"));
    assert!(ok(&format!(
        "https://scripts.example.com/rpa/nfe.py#sha256={}",
        "0".repeat(64)
    )));
    assert!(ok("https://other.example.com/one.ps1"));
    assert!(!ok("https://scripts.example.com/rpa-evil/nfe.py"));
    assert!(!ok("https://scripts.example.com/nfe.py"));
    assert!(!ok("https://other.example.com/two.ps1"));
    assert!(!ok("https://scripts.example.com.evil.example/rpa/nfe.py"));
    assert!(validate_entry("https://scripts.example.com/rpa/").is_ok());
    assert!(validate_entry("https://other.example.com/one.ps1").is_ok());
    assert!(validate_entry("alpine").is_err());
    assert!(validate_entry("https://scripts.example.com/rpa").is_err());
    assert!(validate_entry("https://h.example/a.py#sha256=00").is_err());
}

#[test]
fn a_script_is_kept_in_a_folder_named_after_its_address() {
    let script = parse("http://127.0.0.1:8000/rpa/nfe.py").unwrap();
    let path = local_path(Path::new("scripts"), &script);
    assert_eq!(
        path,
        Path::new("scripts")
            .join("127.0.0.1_8000")
            .join("rpa")
            .join("nfe.py")
    );
    assert_eq!(
        meta_path(&path).file_name().unwrap(),
        "nfe.py.download.json"
    );
}

#[test]
fn the_extension_picks_the_program() {
    let path = Path::new("s.py");
    let args = vec!["--day".to_string(), "1".to_string()];
    assert_eq!(
        command_for(path, "py", "C:\\venv\\python.exe", &args),
        (
            "C:\\venv\\python.exe".to_string(),
            vec!["s.py".to_string(), "--day".to_string(), "1".to_string()]
        )
    );
    let (program, argv) = command_for(Path::new("s.ps1"), "ps1", "python", &[]);
    assert_eq!(program, "powershell.exe");
    assert_eq!(argv.last().unwrap(), "s.ps1");
    assert!(argv.contains(&"Bypass".to_string()));
    let (program, argv) = command_for(Path::new("s.bat"), "bat", "python", &args);
    // By itself: the standard library adds cmd.exe and the quoting.
    assert_eq!((program.as_str(), argv), ("s.bat", args.clone()));
    let (program, argv) = command_for(Path::new("s.exe"), "exe", "python", &args);
    assert_eq!((program.as_str(), argv), ("s.exe", args));
}

#[test]
fn a_script_never_sees_the_servers_own_variables() {
    let inherited = vec![
        ("PATH".into(), "C:\\Windows".into()),
        ("SHUTUP_AND_RUN_TOKEN".into(), "do-not-pass".into()),
        ("Shutup_And_Run_Reach".into(), "do-not-pass".into()),
        ("TEMP".into(), "C:\\Temp".into()),
    ];
    let env = job_env(
        inherited,
        &["GREETING=hi".to_string(), "PATH=D:\\bin".into()],
    );
    let names: Vec<String> = env
        .iter()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        [
            "PATH",
            "TEMP",
            "PYTHONUNBUFFERED",
            "PYTHONIOENCODING",
            "GREETING",
            "PATH"
        ]
    );
    // What the user of the machine set stays.
    let env = job_env(vec![("PythonIOEncoding".into(), "cp1252".into())], &[]);
    assert_eq!(env[0].1, "cp1252");
    assert_eq!(env.len(), 2);
    assert!(env.iter().all(|(_, value)| value != "do-not-pass"));
}

#[test]
fn a_job_keeps_the_end_of_what_it_printed_and_a_crash_leaves_no_file() {
    let output = Output::default();
    assert_eq!(output.last_at(), None, "a script that prints nothing");
    output.fill(&vec![b'x'; 3 * KEEP_OUTPUT][..]);
    output.fill(&b"the end"[..]);
    assert_eq!(output.0.lock().unwrap().len(), KEEP_OUTPUT);
    assert!((crate::status::now_unix() - output.last_at().unwrap()).abs() < 5);
    assert_eq!(output.tail(7), b"the end");
    assert_eq!(output.tail(usize::MAX).len(), KEEP_OUTPUT);

    let dir = temp_dir("runs");
    let runs = dir.join("runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(runs.join("abc.out"), "left").unwrap();
    std::fs::write(runs.join("note.txt"), "a person's").unwrap();
    forget_old_runs(&runs);
    assert!(!runs.join("abc.out").exists());
    assert!(runs.join("note.txt").exists());
    std::fs::remove_file(runs.join("note.txt")).unwrap();
    forget_old_runs(&runs);
    assert!(!runs.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `print` without a flush is in the log while the script runs, accents
/// included, and a flood neither blocks it nor loses its end.
#[tokio::test]
async fn what_a_script_prints_is_read_while_it_runs() {
    if !has_python() {
        eprintln!("no python here: skipped");
        return;
    }
    let server = scripts().await;
    server.bodies.lock().unwrap().insert(
            "talks.py".into(),
            "import os, sys, time\nprint('ação €')\nwhile not os.path.exists('go'): time.sleep(0.05)\nfor _ in range(5000): print('x' * 1023)\nprint('the end')\n".into(),
        );
    let dir = temp_dir("talks");
    let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let mut exits = runtime.take_exits().unwrap();
    let url = format!("{}talks.py", server.base);
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    runtime.start("job-t", &spec(&url, &[], &[])).await.unwrap();
    let mut seen = String::new();
    for _ in 0..300 {
        seen = runtime.tail_logs("job-t", 10).await.unwrap();
        if !seen.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(seen, "ação €");
    std::fs::write(
        local_path(&dir.join("scripts"), &parse(&url).unwrap()).with_file_name("go"),
        "",
    )
    .unwrap();
    assert_eq!(ended(&mut exits).await.1, 0);
    assert_eq!(runtime.tail_logs("job-t", 1).await.unwrap(), "the end");
    assert_eq!(
        runtime.output("job-t", usize::MAX).await.unwrap().len(),
        KEEP_OUTPUT
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An argument of a batch file is text: what follows a `&` in it is
/// never a command of its own.
#[cfg(windows)]
#[tokio::test]
async fn an_argument_of_a_batch_file_never_becomes_a_command() {
    let server = scripts().await;
    server.bodies.lock().unwrap().insert(
        "args.bat".into(),
        "@echo off\r\necho first %1\r\necho second %2\r\nexit /b 5\r\n".into(),
    );
    let dir = temp_dir("bat");
    let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let mut exits = runtime.take_exits().unwrap();
    let url = format!("{}args.bat", server.base);
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    let escaped = dir.join("escaped.txt");
    let hostile = format!("a&echo x>{}", escaped.display());
    runtime
        .start("job-bat", &spec(&url, &[], &[&hostile, "two words"]))
        .await
        .unwrap();
    assert_eq!(ended(&mut exits).await.1, 5);
    let logs = runtime.tail_logs("job-bat", 10).await.unwrap();
    assert!(logs.contains("second \"two words\""), "{logs}");
    assert!(!escaped.exists(), "{logs}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sar-native-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn python() -> String {
    if cfg!(windows) { "python" } else { "python3" }.to_string()
}

fn has_python() -> bool {
    std::process::Command::new(python())
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

/// A server of scripts on loopback: `/rpa/NAME` answers the body set for
/// it, with an ETag, and 304 to an `If-None-Match` that matches. It
/// counts the requests and the conditional ones.
struct Scripts {
    base: String,
    bodies: Arc<Mutex<HashMap<String, String>>>,
    hits: Arc<Mutex<(u32, u32)>>,
}

async fn scripts() -> Scripts {
    use axum::extract::{Path as UrlPath, State};
    use axum::http::{HeaderMap, StatusCode};
    type Shared = (Arc<Mutex<HashMap<String, String>>>, Arc<Mutex<(u32, u32)>>);
    async fn serve(
        State((bodies, hits)): State<Shared>,
        UrlPath(name): UrlPath<String>,
        headers: HeaderMap,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        let body = bodies.lock().unwrap().get(&name).cloned();
        let Some(body) = body else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let etag = format!("\"{}\"", body.len());
        let mut hits = hits.lock().unwrap();
        hits.0 += 1;
        if let Some(asked) = headers.get("if-none-match") {
            hits.1 += 1;
            if asked.to_str().unwrap() == etag {
                return StatusCode::NOT_MODIFIED.into_response();
            }
        }
        ([("etag", etag)], body).into_response()
    }
    let bodies = Arc::new(Mutex::new(HashMap::new()));
    let hits = Arc::new(Mutex::new((0, 0)));
    let app = axum::Router::new()
        .route("/rpa/{name}", axum::routing::get(serve))
        .with_state((bodies.clone(), hits.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://127.0.0.1:{}/rpa/",
        listener.local_addr().unwrap().port()
    );
    tokio::spawn(async move { axum::serve(listener, app).await });
    Scripts { base, bodies, hits }
}

fn spec(image: &str, env: &[&str], command: &[&str]) -> StartSpec {
    StartSpec {
        image: image.to_string(),
        env: env.iter().map(|s| s.to_string()).collect(),
        command: Some(command.iter().map(|s| s.to_string()).collect()),
        deadline_unix: 0,
        nano_cpus: None,
        memory_bytes: None,
        shm_bytes: None,
        binds: Vec::new(),
    }
}

async fn ended(exits: &mut tokio::sync::mpsc::UnboundedReceiver<(String, i64)>) -> (String, i64) {
    tokio::time::timeout(Duration::from_secs(60), exits.recv())
        .await
        .expect("the script ended in time")
        .expect("an exit")
}

/// 0.3.16: a script of the machine's own folder runs where it is, and is
/// never fetched, cleaned or looked for outside the folder.
#[tokio::test]
async fn a_script_of_the_machines_folder_runs_where_it_is() {
    let dir = temp_dir("own");
    let folder = dir.join("robots");
    std::fs::create_dir_all(folder.join("day 1")).unwrap();
    std::fs::write(
        folder.join("day 1/say.py"),
        "import os, sys\nprint(os.path.basename(os.getcwd()), *sys.argv[1:])\nsys.exit(4)\n",
    )
    .unwrap();
    std::fs::write(dir.join("outside.py"), "print(1)").unwrap();
    let new = || ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let image = "local:day 1/say.py";
    assert!(!new().has_image(image).await, "no folder named");
    let runtime = new().with_local(Some(folder.clone()));
    let mut exits = runtime.take_exits().unwrap();
    assert!(runtime.has_image(image).await);
    assert!(!runtime.has_image("local:gone.py").await);
    assert!(!runtime.has_image("local:../outside.py").await);
    runtime.pull(image, &|_, _| {}).await.unwrap();
    runtime
        .start("job-own", &spec(image, &[], &["a", "b c"]))
        .await
        .unwrap();
    assert_eq!(ended(&mut exits).await.1, 4);
    let logs = runtime.tail_logs("job-own", 10).await.unwrap();
    assert!(logs.contains("day 1 a b c"), "{logs}");
    assert!(runtime.image_in_use(image).await.unwrap());
    assert!(runtime.remove_image(image).await.is_err());
    assert!(folder.join("day 1/say.py").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_script_is_fetched_once_asked_again_only_if_changed_and_run_with_its_env() {
    if !has_python() {
        eprintln!("no python here: skipped");
        return;
    }
    let server = scripts().await;
    server.bodies.lock().unwrap().insert(
            "hello.py".into(),
            "import os, sys\nprint(os.environ.get('GREETING'), *sys.argv[1:])\nprint('cwd', os.path.basename(os.getcwd()))\nsys.exit(3)\n".into(),
        );
    let dir = temp_dir("fetch");
    let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let mut exits = runtime.take_exits().unwrap();
    let url = format!("{}hello.py", server.base);
    assert!(!runtime.has_image(&url).await);
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    assert!(runtime.has_image(&url).await);
    // The copy here is current: the server is asked, and answers 304.
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    assert_eq!(*server.hits.lock().unwrap(), (2, 1));

    runtime
        .start("job-1", &spec(&url, &["GREETING=hi"], &["a", "b"]))
        .await
        .unwrap();
    assert_eq!(ended(&mut exits).await, ("job-1".to_string(), 3));
    assert_eq!(
        runtime.inspect("job-1").await.unwrap(),
        Inspected::Exited { exit_code: 3 }
    );
    let logs = runtime.tail_logs("job-1", 10).await.unwrap();
    assert!(logs.contains("hi a b"), "{logs}");
    // It runs in the folder it is kept in.
    assert!(logs.contains("cwd rpa"), "{logs}");
    assert_eq!(runtime.list_stopped().await.unwrap(), ["job-1"]);
    runtime.remove("job-1").await.unwrap();
    assert_eq!(runtime.inspect("job-1").await.unwrap(), Inspected::NotFound);

    // Changed on the server: fetched again.
    server
        .bodies
        .lock()
        .unwrap()
        .insert("hello.py".into(), "print('second')\n".into());
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    runtime.start("job-2", &spec(&url, &[], &[])).await.unwrap();
    assert_eq!(ended(&mut exits).await.1, 0);
    assert!(runtime
        .tail_logs("job-2", 10)
        .await
        .unwrap()
        .contains("second"));
    runtime.remove("job-2").await.unwrap();

    // Gone from the server: its 404 is an answer, not a network failure.
    server.bodies.lock().unwrap().clear();
    assert!(runtime.pull(&url, &|_, _| {}).await.is_err());
    runtime.remove_image(&url).await.unwrap();
    assert!(!runtime.has_image(&url).await);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 0.4.6: jobs that start together fetch the same new script together.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jobs_that_fetch_one_script_together_each_get_it_whole() {
    let server = scripts().await;
    let body = format!("{}print('whole')\n", "# x\n".repeat(250_000));
    let dir = temp_dir("together");
    let runtime =
        Arc::new(ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap());
    for round in 0..10 {
        let name = format!("new{round}.py");
        server
            .bodies
            .lock()
            .unwrap()
            .insert(name.clone(), body.clone());
        let image = format!("{}{name}", server.base);
        let pulls: Vec<_> = (0..8)
            .map(|_| {
                let (runtime, image) = (runtime.clone(), image.clone());
                tokio::spawn(async move {
                    runtime.pull(&image, &|_, _| {}).await?;
                    Ok::<_, RuntimeError>(std::fs::read(runtime.script(&image)?.1))
                })
            })
            .collect();
        for pull in pulls {
            let kept = pull.await.unwrap().unwrap().unwrap();
            assert!(kept == body.as_bytes(), "{} bytes kept", kept.len());
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_pinned_script_runs_from_its_copy_and_a_wrong_one_is_never_kept() {
    let server = scripts().await;
    let body = "print('pinned')\n";
    server
        .bodies
        .lock()
        .unwrap()
        .insert("p.py".into(), body.into());
    let pin: String = Sha256::digest(body.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = temp_dir("pin");
    let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let url = format!("{}p.py#sha256={pin}", server.base);
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    // The copy matched its pin: the second asked nobody.
    assert_eq!(server.hits.lock().unwrap().0, 1);
    assert!(runtime.has_image(&url).await);

    let wrong = format!("{}p.py#sha256={}", server.base, "0".repeat(64));
    let err = runtime.pull(&wrong, &|_, _| {}).await.unwrap_err();
    assert!(err.to_string().contains("not the"), "{err}");
    assert!(!runtime.has_image(&wrong).await);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_killed_script_takes_what_it_started_with_it() {
    if !has_python() {
        eprintln!("no python here: skipped");
        return;
    }
    let server = scripts().await;
    // The script starts a child that would outlive it, writes the
    // child's pid, and waits.
    server.bodies.lock().unwrap().insert(
            "tree.py".into(),
            "import subprocess, sys, time\nchild = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(600)'])\nopen('child.pid', 'w').write(str(child.pid))\nprint('started', flush=True)\ntime.sleep(600)\n".into(),
        );
    let dir = temp_dir("tree");
    let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let mut exits = runtime.take_exits().unwrap();
    let url = format!("{}tree.py", server.base);
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    let mut job = spec(&url, &[], &[]);
    job.deadline_unix = 1;
    runtime.start("job-tree", &job).await.unwrap();
    let pid_file =
        local_path(&dir.join("scripts"), &parse(&url).unwrap()).with_file_name("child.pid");
    let mut pid = None;
    // 30 s: a Windows runner busy with the rest of the suite has taken
    // more than 10 to start Python twice.
    for _ in 0..300 {
        if let Some(read) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
        {
            pid = Some(read);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let pid = pid.expect("the child started");
    assert_eq!(runtime.running_ids().await.unwrap(), ["job-tree"]);
    // Past its deadline: the launcher's reaper would kill it now.
    assert_eq!(runtime.list_expired(2).await.unwrap(), ["job-tree"]);
    runtime.kill("job-tree").await.unwrap();
    assert_eq!(ended(&mut exits).await, ("job-tree".to_string(), KILLED));
    assert!(alive(pid).is_some(), "the check works here");
    let mut gone = false;
    for _ in 0..50 {
        if alive(pid) == Some(false) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(gone, "the child {pid} outlived the job");
    runtime.remove("job-tree").await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn what_a_script_left_running_ends_when_it_ends() {
    if !has_python() {
        eprintln!("no python here: skipped");
        return;
    }
    let server = scripts().await;
    server.bodies.lock().unwrap().insert(
            "leaves.py".into(),
            "import subprocess, sys\nchild = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(600)'])\nopen('left.pid', 'w').write(str(child.pid))\n".into(),
        );
    let dir = temp_dir("leaves");
    let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let mut exits = runtime.take_exits().unwrap();
    let url = format!("{}leaves.py", server.base);
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    runtime
        .start("job-leaves", &spec(&url, &[], &[]))
        .await
        .unwrap();
    assert_eq!(ended(&mut exits).await.1, 0);
    let pid: u32 = std::fs::read_to_string(
        local_path(&dir.join("scripts"), &parse(&url).unwrap()).with_file_name("left.pid"),
    )
    .unwrap()
    .trim()
    .parse()
    .unwrap();
    let mut gone = false;
    for _ in 0..50 {
        if alive(pid) == Some(false) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(gone, "the process {pid} the script left outlived it");
    runtime.remove("job-leaves").await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Job Object's memory limit holds: a script that grows past it is
/// refused the memory (512 MiB asked, 128 MiB allowed), and the job is
/// said to have reached it.
#[cfg(windows)]
#[tokio::test]
async fn a_script_over_its_memory_limit_is_refused_the_memory() {
    if !has_python() {
        eprintln!("no python here: skipped");
        return;
    }
    let server = scripts().await;
    server.bodies.lock().unwrap().insert(
            "big.py".into(),
            "blocks = []\nfor _ in range(64):\n    blocks.append(bytearray(8 * 1024 * 1024))\nprint('allocated', flush=True)\n".into(),
        );
    let dir = temp_dir("memory");
    let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
    let mut exits = runtime.take_exits().unwrap();
    let url = format!("{}big.py", server.base);
    runtime.pull(&url, &|_, _| {}).await.unwrap();
    let mut job = spec(&url, &[], &[]);
    job.memory_bytes = Some(128 * 1024 * 1024);
    runtime.start("job-big", &job).await.unwrap();
    let (_, code) = ended(&mut exits).await;
    assert_ne!(code, 0);
    let logs = runtime.tail_logs("job-big", 20).await.unwrap();
    assert!(!logs.contains("allocated"), "{logs}");
    assert!(runtime.oom_killed("job-big").await.unwrap());
    let stats = runtime.stats("job-big").await.unwrap().unwrap();
    assert!(stats.cpu_ns.is_some());
    runtime.remove("job-big").await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The whole of a Windows server above the runtime: admission with the
/// allowlist of addresses, the fetch (`pull_policy` always), the run,
/// the exit through the watcher, the row and the log file.
#[tokio::test]
async fn a_server_of_scripts_runs_a_job_end_to_end() {
    use crate::launcher::{LaunchError, LaunchOutcome, LaunchRequest, Launcher};
    if !has_python() {
        eprintln!("no python here: skipped");
        return;
    }
    let server = scripts().await;
    server.bodies.lock().unwrap().insert(
        "job.py".into(),
        "import sys\nprint('ran', *sys.argv[1:])\nsys.exit(3)\n".into(),
    );
    let dir = temp_dir("launcher");
    let mut settings = crate::config::Settings::from_toml_and_env(
            &format!(
                "token = \"test-token-value-ok\"\nmax_slots = 2\nallowlist = [\"alpine\"]\nhistory_path = '{}'\nresource_profile = \"none\"\n",
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::new(),
        )
        .unwrap();
    settings.scripts = true;
    settings.allowlist = vec![server.base.clone()];
    let runtime =
        Arc::new(ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap());
    let launcher = Launcher::new(settings, runtime.clone()).unwrap();
    spawn_exit_watcher(runtime, launcher.clone());
    let request = |image: &str| LaunchRequest {
        image: image.into(),
        env: HashMap::new(),
        timeout_secs: Some(60),
        cpu: None,
        memory_bytes: None,
        shm_bytes: None,
        command: Some(vec!["--day".into(), "1".into()]),
        job_key: None,
        callback_url: None,
        concurrency_key: None,
        files: false,
    };
    assert!(matches!(
        launcher.launch(request("alpine")).await,
        Err(LaunchError::BadRequest(_))
    ));
    assert!(matches!(
        launcher
            .launch(request("https://elsewhere.example/rpa/job.py"))
            .await,
        Err(LaunchError::Forbidden)
    ));
    let url = format!("{}job.py", server.base);
    let id = match launcher.launch(request(&url)).await.unwrap() {
        LaunchOutcome::Created(job) => job.id,
        LaunchOutcome::Existing(_) => panic!("a new job"),
    };
    let mut row = None;
    for _ in 0..300 {
        let job = launcher.job(&id, true).await.unwrap().unwrap();
        if job.ended_at.is_some() {
            row = Some(job);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let row = row.expect("the job ended");
    assert_eq!(row.exit_code, Some(3));
    assert!(row.logs.unwrap_or_default().contains("ran --day 1"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whether a process is still there. None where this cannot be told.
fn alive(pid: u32) -> Option<bool> {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only asks whether the process exists. A
        // zombie of ours would still answer, but the child's parent
        // was the script, which is gone.
        Some(unsafe { libc::kill(pid as i32, 0) } == 0)
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()))
    }
}
