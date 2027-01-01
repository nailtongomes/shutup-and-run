use super::*;
use crate::store::NewJob;

#[test]
fn each_image_gets_its_own_peak_and_the_memory_to_ask_for() {
    let mib = 1024 * 1024;
    let job = |n: i64, image: &str, peak: Option<u64>| JobRecord {
        image_id: None,
        id: format!("job-{n}"),
        image: image.into(),
        job_key: None,
        started_at: n * 1000,
        ended_at: Some(n * 1000 + 60),
        exit_code: Some(0),
        reason: None,
        callback_url: None,
        logs: None,
        oom_killed: false,
        cpu_ms: None,
        memory_peak: peak.map(|p| p * mib),
        network_bytes: peak.map(|p| p * mib / 10),
        disk_bytes: peak.map(|p| p * mib * 2),
        pull: None,
        run_mark: None,
    };
    let jobs = vec![
        job(1, "rpa", Some(900)),
        job(2, "rpa", Some(1100)),
        job(3, "rpa", Some(1000)),
        job(4, "report", Some(200)),
        job(5, "report", None),
        JobRecord {
            image_id: None,
            ended_at: None,
            ..job(6, "report", Some(5000))
        },
    ];
    let images = by_image(&jobs);
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].image, "rpa");
    assert_eq!((images[0].jobs, images[0].measured), (3, 3));
    assert_eq!(images[0].memory_peak_max, Some(1100 * mib));
    // Twice 1100 MiB is 2200, rounded up to 2304.
    assert_eq!(images[0].memory_to_ask, Some(2304 * mib));
    // Two finished jobs, one measured: numbers, no suggestion; the
    // running one is not counted.
    assert_eq!((images[1].jobs, images[1].measured), (2, 1));
    assert_eq!(images[1].memory_to_ask, None);
    assert_eq!(
            image_text(&images[1]),
            "  report: 2 jobs, 1 measured, memory peak 200 MiB at most (200 MiB on average), network 20 MiB a job, disk 400 MiB a job"
        );
}

#[test]
fn the_summary_suggests_a_memory_limit_and_slots_only_from_enough_readings() {
    let dir = std::env::temp_dir().join(format!(
        "shutup-and-run-jobs-summary-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("jobs.sqlite");
    let store = Store::open(&path).unwrap();
    let mib = 1024 * 1024;
    let add = |n: i64, peak: u64| {
        let id = format!("job-{n}");
        store
            .insert_running(&NewJob {
                id: id.clone(),
                image: "registry.example/protocol:1".into(),
                job_key: None,
                started_at: n * 1000,
                callback_url: None,
                managed: None,
                memory_limit: None,
                memory_reserved: None,
                memory_named: false,
                concurrency_key: None,
                repeat: None,
                label: None,
                run_mark: None,
                files: None,
            })
            .unwrap();
        store
            .finish(&id, n * 1000 + 100, Some(0), crate::REASON_EXITED, "")
            .unwrap();
        // 40 s of processor in 100 s: 0.4 of one.
        store
            .set_usage(&id, Some(40_000), Some(peak), None)
            .unwrap();
    };
    for n in 1..=4 {
        add(n, (100 + 70 * n as u64) * mib);
    }
    let mut settings =
        crate::config::Settings::from_json_map(&crate::config::default_map()).unwrap();
    settings.max_job_memory = Some(2048 * mib);
    settings.max_job_cpus = Some(1.0);
    settings.max_slots = 1;
    let machine = Machine {
        memory_total: Some(6 * 1024 * mib),
        cpus: 4,
    };
    let out = summary_out(&path, 20, Some(&settings), machine);
    assert_eq!(
        out.json["suggestion"],
        Value::Null,
        "4 readings are too few"
    );
    assert!(out.text.contains("fewer than 5 jobs"), "{}", out.text);

    add(5, 380 * mib);
    let out = summary_out(&path, 20, Some(&settings), machine);
    assert_eq!(out.json["summary"]["measured"], 5);
    assert_eq!(out.json["summary"]["memory_peak_max"], 380 * mib);
    assert_eq!(out.json["summary"]["cpus_max"], 0.4);
    // Twice 380 MiB is 760, rounded up to 768; 6 GiB holds 8 of those,
    // and 4 processors 4 jobs of 1.
    assert_eq!(
        out.json["suggestion"],
        json!({"max_job_memory": "768m", "max_slots": 4})
    );
    assert!(
        out.text
            .contains("max_job_memory 768m would fit 4 slots (now 1)"),
        "{}",
        out.text
    );
    let check = crate::cli::capacity_check(&settings, &path, machine).unwrap();
    assert_eq!(check.code(), "ROOM_FOR_MORE_SLOTS");
    assert!(check
        .detail
        .contains("at max_job_memory 768m, 4 slots fit (now 1)"));
    // On a shared PC that keeps 4 GiB for its owner, its jobs may
    // commit 2 GiB together: 2 of 768m, not 4.
    let mut shared = settings.clone();
    shared.shared_pc = true;
    shared.min_free_memory = 4 * 1024 * mib;
    let check = crate::cli::capacity_check(&shared, &path, machine).unwrap();
    assert!(check
        .detail
        .contains("at max_job_memory 768m, 2 slots fit (now 1)"));

    // Already as many slots as fit: nothing to say.
    settings.max_slots = 4;
    assert!(crate::cli::capacity_check(&settings, &path, machine).is_none());
    // Never a limit above the one in force.
    let summary = summary(&store.recent(20).unwrap());
    let tight = capacity(&summary, Some(512 * mib), None, 1, Some(2048 * mib), 4);
    assert_eq!(
        tight,
        Some(Capacity {
            max_job_memory: 512 * mib,
            max_slots: 4
        })
    );
    assert_eq!(capacity(&summary, None, None, 1, Some(2048 * mib), 4), None);
    assert_eq!(size_value(2048 * mib), "2g");
    // One line per image: here one image, five measured.
    assert_eq!(
        out.json["images"][0]["image"],
        "registry.example/protocol:1"
    );
    assert_eq!(out.json["images"][0]["memory_to_ask"], 768 * mib);
    assert!(out.text.contains(
            "\n  registry.example/protocol:1: 5 jobs, 5 measured, memory peak 380 MiB at most (296 MiB on average); ask for memory 768m"
        ), "{}", out.text);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jobs_lists_the_last_ones_with_how_each_ended_and_nothing_a_job_was_given() {
    let dir = std::env::temp_dir().join(format!("shutup-and-run-jobs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("jobs.sqlite");
    assert_eq!(jobs_out(&path, 20).json["jobs"], json!([]));

    let store = Store::open(&path).unwrap();
    let start = |id: &str, at: i64| {
        store
            .insert_running(&NewJob {
                id: id.into(),
                image: "registry.example/protocol:1".into(),
                job_key: Some(format!("key-{id}")),
                started_at: at,
                callback_url: Some("https://api.example/result?secret=callback-secret".into()),
                managed: None,
                memory_limit: None,
                memory_reserved: None,
                memory_named: false,
                concurrency_key: None,
                repeat: None,
                label: None,
                run_mark: None,
                files: None,
            })
            .unwrap();
    };
    let noisy = "PASSWORD=container-output-secret";
    start("a-ok", 1_000);
    store
        .finish("a-ok", 1_030, Some(0), crate::REASON_EXITED, noisy)
        .unwrap();
    store
        .set_usage("a-ok", Some(12_345), Some(300 << 20), Some(12 << 20))
        .unwrap();
    start("b-failed", 1_100);
    store
        .finish("b-failed", 1_105, Some(3), crate::REASON_EXITED, noisy)
        .unwrap();
    start("c-timeout", 1_200);
    store
        .finish("c-timeout", 1_500, Some(137), REASON_TIMEOUT, noisy)
        .unwrap();
    start("d-killed", 1_600);
    store
        .finish("d-killed", 1_601, Some(137), REASON_LAUNCHER, noisy)
        .unwrap();
    start("e-start", 1_700);
    store
        .finish(
            "e-start",
            1_702,
            None,
            REASON_START_FAILED,
            "failed to pull image",
        )
        .unwrap();
    start("f-running", 1_800);

    let out = jobs_out(&path, 20);
    assert_eq!(out.code, 0);
    let jobs = out.json["jobs"].as_array().unwrap();
    let seen: Vec<(&str, &str)> = jobs
        .iter()
        .map(|j| (j["id"].as_str().unwrap(), j["status"].as_str().unwrap()))
        .collect();
    assert_eq!(
        seen,
        [
            ("f-running", "running"),
            ("e-start", "failed"),
            ("d-killed", "killed"),
            ("c-timeout", "timeout"),
            ("b-failed", "failed"),
            ("a-ok", "ok"),
        ]
    );
    let ok = &jobs[5];
    assert_eq!(ok["image"], "registry.example/protocol:1");
    assert_eq!(ok["started_at"], "1970-01-01T00:16:40Z");
    assert_eq!(ok["ended_at"], "1970-01-01T00:17:10Z");
    assert_eq!(ok["duration_secs"], 30);
    assert_eq!(ok["exit_code"], 0);
    assert!(ok["failure"].is_null());
    assert_eq!(
        (ok["cpu_ms"].clone(), ok["memory_peak_bytes"].clone()),
        (json!(12_345), json!(300 << 20))
    );
    assert!(jobs[4]["cpu_ms"].is_null() && jobs[4]["memory_peak_bytes"].is_null());
    assert_eq!(ok["network_bytes"], json!(12 << 20));
    assert!(out
        .text
        .contains("used: cpu 12.3 s, memory peak 300 MiB, network 12 MiB"));
    assert_eq!(jobs[4]["failure"], "the container exited with code 3");
    assert_eq!(jobs[1]["failure"], "did not start: failed to pull image");
    assert!(jobs[1]["exit_code"].is_null());
    assert!(jobs[0]["ended_at"].is_null() && jobs[0]["duration_secs"].is_null());
    assert!(jobs[3]["failure"].as_str().unwrap().contains("time limit"));

    // Exactly these fields: no env, command, key, callback, and no
    // output (only where its log is, null here: nothing was saved).
    let mut fields: Vec<&str> = ok.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "cpu_ms",
            "disk_bytes",
            "duration_secs",
            "ended_at",
            "exit_code",
            "failure",
            "id",
            "image",
            "log",
            "memory_peak_bytes",
            "network_bytes",
            "oom_killed",
            "pull",
            "started_at",
            "status"
        ]
    );
    for output in [out.json.to_string(), out.text.clone()] {
        for secret in ["container-output-secret", "callback-secret", "key-a-ok"] {
            assert!(!output.contains(secret), "{secret} in {output}");
        }
    }
    assert!(out.text.contains("why: the container exited with code 3"));

    // --limit, newest first.
    let two = jobs_out(&path, 2);
    assert_eq!(two.json["jobs"].as_array().unwrap().len(), 2);
    assert_eq!(two.json["jobs"][0]["id"], "f-running");

    // The history has a ceiling: the oldest finished rows go, a running
    // one stays whatever its age.
    assert_eq!(store.purge_beyond(2).unwrap(), 3);
    let left: Vec<String> = store
        .recent(50)
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(left, ["f-running", "e-start", "d-killed"]);
}
