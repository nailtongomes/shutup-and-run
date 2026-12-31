//! Everything here is made in a temporary folder of the test's own, the
//! places a link leads to included: nothing outside it is ever named.
use super::*;

/// The test's folder, removed at its end, and the storage inside it.
struct Place {
    base: PathBuf,
    storage: Storage,
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn place(name: &str) -> Place {
    let base = std::env::temp_dir().join(format!("sar-files-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let storage = Storage {
        dir: base.join("storage"),
        max: Share::Percent(DEFAULT_PERCENT),
        days: DEFAULT_DAYS,
    };
    storage.ready().unwrap();
    Place { base, storage }
}

fn robot(storage: &Storage, name: &str) -> PathBuf {
    Dir::open(&storage.robots())
        .and_then(|dir| dir.make(name, 0o777))
        .unwrap();
    storage.robots().join(name)
}

#[test]
fn a_robots_name_is_one_folder_and_is_never_changed_into_another() {
    let named = |name: &str| robot_of(&HashMap::from([("COMPUTERNAME".into(), name.into())]));
    for good in ["ACME-VM01-INVOICES-SR", " beta_robô 2 ", "a.b(1)@x"] {
        assert_eq!(named(good).unwrap(), good.trim());
    }
    let long = "x".repeat(65);
    for bad in [
        "", " ", ".", "..", "../x", "a/b", "a\\b", "a:b", ".hidden", "end.", "nul", "a\nb", &long,
    ] {
        assert!(named(bad).is_err(), "{bad:?}");
    }
    assert!(robot_of(&HashMap::new()).is_err());
}

#[test]
fn a_job_gets_its_folder_and_the_shared_one_and_a_script_their_paths() {
    let place = place("stage");
    let storage = &place.storage;
    let spec = || StartSpec {
        image: "alpine".into(),
        env: vec!["A=1".into(), format!("{ENV_FILES}=/elsewhere")],
        command: None,
        deadline_unix: 0,
        nano_cpus: None,
        memory_bytes: None,
        shm_bytes: None,
        binds: Vec::new(),
    };
    let own = storage.robots().join("ACME-1");
    let mut linux = spec();
    storage.stage("ACME-1", false, &mut linux).unwrap();
    assert_eq!(
        linux.binds,
        [
            format!("{}:/files", own.display()),
            format!("{}:/shared:ro", storage.shared().display()),
        ]
    );
    assert_eq!(
        linux.env,
        ["A=1", "SHUR_FILES_DIR=/files", "SHUR_SHARED_DIR=/shared"]
    );
    let mut windows = spec();
    storage.stage("ACME-1", true, &mut windows).unwrap();
    assert!(windows.binds.is_empty(), "a Windows server mounts nothing");
    assert_eq!(windows.env[1], format!("SHUR_FILES_DIR={}", own.display()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        // Any user of a container writes in its own; no user of the machine
        // but the service gets there.
        assert_eq!((mode(&own), mode(&storage.robots())), (0o777, 0o700));
        assert_eq!(mode(&storage.shared()), 0o755);
    }
}

#[test]
fn the_limit_is_a_part_of_the_room_and_does_not_shrink_as_they_write() {
    let mut place = place("limit");
    let free = place.storage.disk_free().unwrap();
    let near = |a: u64, b: u64| a.abs_diff(b) < 1 << 30;
    assert!(near(place.storage.limit(0), (free / 5).max(MIN_LIMIT)));
    // 50 GiB they have already count as room that was theirs to take.
    let kept = 50 << 30;
    let part = ((free + kept) / 5).max(MIN_LIMIT);
    assert!(near(place.storage.limit(kept), part));
    place.storage.max = Share::Percent(1);
    assert!(place.storage.limit(0) >= MIN_LIMIT);
    place.storage.max = Share::Bytes(100 << 30);
    assert_eq!(place.storage.limit(7), 100 << 30);
}

#[cfg(unix)]
#[test]
fn what_a_robot_planted_leads_nowhere() {
    use std::os::unix::fs::symlink;
    let place = place("links");
    let storage = &place.storage;
    let own = robot(storage, "ACME-1");
    // Beside the storage, still in the test's own folder.
    let outside = place.base.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret"), "no").unwrap();
    std::fs::write(own.join("mine"), "yes").unwrap();
    symlink(outside.join("secret"), own.join("file")).unwrap();
    symlink(&outside, own.join("folder")).unwrap();
    let pipe = std::ffi::CString::new(own.join("pipe").to_str().unwrap()).unwrap();
    // SAFETY: a path that ends in a NUL.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);

    let top = || top_of(storage, Some("ACME-1")).unwrap();
    assert!(top().file("mine").is_ok());
    for link in ["file", "pipe", "folder"] {
        assert!(top().file(link).is_err(), "{link}");
    }
    assert!(top().below(&["folder"]).is_err());
    assert!(top().make("folder", 0o777).is_err(), "nor to write");
    // The measure sees the links, never what is behind them.
    assert_eq!(top().size().files, 4);
    let mut seen = Vec::new();
    top().walk(&mut |_, depth, name, _| {
        seen.push((depth, name.to_string_lossy().into_owned()));
        true
    });
    assert!(seen.iter().all(|(depth, _)| *depth == 0), "{seen:?}");
    // The whole folder a link: not a robot's.
    symlink(&outside, storage.robots().join("BETA-1")).unwrap();
    assert!(top_of(storage, Some("BETA-1")).is_err());
    assert!(outside.join("secret").exists());
}

#[test]
fn a_path_never_climbs() {
    for bad in [
        "",
        "..",
        "a/../b",
        "/etc/passwd",
        "a//b",
        "a/",
        "./a",
        "a\0b",
    ] {
        assert!(parts(bad).is_none(), "{bad:?}");
    }
    assert_eq!(split("a/b/c.txt"), Some(("c.txt", vec!["a", "b"])));
}

#[test]
fn what_nothing_touched_for_60_days_goes_but_in_keep_or_of_a_robot_that_runs() {
    let place = place("old");
    let storage = &place.storage;
    for name in ["ACME-1", "BETA-1"] {
        let own = robot(storage, name);
        for folder in ["keep/a", "done/2026"] {
            std::fs::create_dir_all(own.join(folder)).unwrap();
            std::fs::write(own.join(folder).join("x.pdf"), "x").unwrap();
        }
        std::fs::write(own.join("checkpoint.json"), "{}").unwrap();
    }
    std::fs::write(storage.shared().join("helper.py"), "x").unwrap();
    let after = |days: u64| SystemTime::now() + Duration::from_secs(days * 86_400);
    assert_eq!(storage.clean_old(after(59), |_| true).files, 0);
    let gone = storage.clean_old(after(61), |robot| robot != "BETA-1");
    assert_eq!(gone.files, 2);
    let acme = storage.robots().join("ACME-1");
    assert!(acme.join("keep/a/x.pdf").exists());
    assert!(acme.join("done/2026").exists(), "its folders stay");
    assert!(!acme.join("checkpoint.json").exists());
    assert!(storage.robots().join("BETA-1/checkpoint.json").exists());
    assert!(storage.shared().join("helper.py").exists());
    let never = Storage {
        days: 0,
        ..storage.clone()
    };
    assert_eq!(never.clean_old(after(9999), |_| true).files, 0);

    let book = Book::default();
    assert_eq!(book.used(), None, "not looked at yet");
    book.measure_all(storage);
    assert_eq!((book.of("ACME-1").unwrap().files, book.count()), (1, 2));
    std::fs::rename(&acme, place.base.join("gone")).unwrap();
    book.measure(storage, "ACME-1");
    assert_eq!((book.of("ACME-1"), book.count()), (None, 1));
}

/// 1.7.0: a service cut in the middle of a send left a file no one asked for.
#[test]
fn what_a_cut_send_left_goes_and_nothing_else_does() {
    let place = place("cut");
    let storage = &place.storage;
    let own = robot(storage, "ACME-1");
    std::fs::create_dir_all(own.join("in")).unwrap();
    let id = crate::launcher::random_id;
    let gone = [
        own.join("in").join(format!("{PART}{}", id())),
        own.join(format!("{PART}{}-{}", id(), id())),
        storage.shared().join(format!("{PART}{}-{}", id(), id())),
    ];
    let stay = [
        // One on its way in now, and what only looks like one.
        own.join(format!("{PART}{}-{}", *THIS_RUN, id())),
        own.join(".upload-notes"),
        own.join("in/list.csv"),
    ];
    for path in gone.iter().chain(&stay) {
        std::fs::write(path, "half").unwrap();
    }
    storage.clean_cut();
    assert!(gone.iter().all(|path| !path.exists()));
    assert!(stay.iter().all(|path| path.exists()));
}

/// Where a read leaves no trace, a file read every day looks like one nobody
/// wants.
#[test]
fn a_robot_that_runs_keeps_what_it_may_only_read() {
    let day = 86_400;
    let now = 1_000 * day;
    assert!(may_read(false, Some(now - 59 * day), now, 60));
    assert!(!may_read(false, Some(now - 61 * day), now, 60));
    assert!(!may_read(false, None, now, 60));
    assert!(!may_read(true, Some(now), now, 60), "there the reads tell");

    // The answer is this disk's own; what is asked leaves nothing behind.
    let place = place("reads");
    let trash = place.storage.trash();
    assert_eq!(keeps_reads(&trash), keeps_reads(&trash));
    assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 0);
    assert!(!keeps_reads(&place.base.join("not-there")));
}
