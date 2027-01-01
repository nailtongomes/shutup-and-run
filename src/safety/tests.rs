use super::*;

fn run(readings: &Readings) -> Assessment {
    assess(readings, &[], 1_000_000, &mut Latch::new())
}

fn codes(assessment: &Assessment) -> Vec<(&str, Level)> {
    assessment
        .findings
        .iter()
        .map(|f| (f.code.as_str(), f.level))
        .collect()
}

fn windows_pc(cpus: u64, total: u64, available: u64) -> Readings {
    Readings {
        windows: true,
        inner: Inner {
            cpus: Some(cpus),
            memory_total: Some(2 * GIB),
            memory_available: Some(GIB + GIB / 2),
            disk_free: Some(100 * GIB),
            load1: Some(0.1),
        },
        host: Some(Feed {
            idle_secs: Some(600),
            memory_total: Some(total),
            memory_available: Some(available),
            cpus: Some(cpus),
            cpu_busy_percent: Some(10),
            disk_available: Some(80 * GIB),
            ..Feed::default()
        }),
    }
}

#[test]
fn a_roomy_machine_is_healthy_and_needs_no_consent() {
    let found = run(&Readings::healthy());
    assert_eq!(found.level(), Level::Healthy);
    assert_eq!(admission(&found, None), Admission::Open);
    let found = run(&windows_pc(16, 16 * GIB, 9 * GIB));
    assert_eq!(codes(&found), vec![]);
}

#[test]
fn a_reading_that_is_missing_blocks_and_is_never_healthy() {
    for broken in [
        Inner {
            memory_available: None,
            ..Readings::healthy().inner
        },
        Inner {
            disk_free: None,
            ..Readings::healthy().inner
        },
        Inner {
            load1: None,
            ..Readings::healthy().inner
        },
    ] {
        let found = run(&Readings {
            inner: broken,
            ..Readings::healthy()
        });
        assert_eq!(
            codes(&found),
            vec![(TELEMETRY_MISSING, Level::Blocked)],
            "{broken:?}"
        );
    }
    let all = run(&Readings::default());
    assert!(all.findings[0].detail.contains("memory, disk, CPU load"));
}

#[test]
fn a_windows_pc_that_says_nothing_about_itself_needs_the_owner() {
    let mut silent = windows_pc(16, 16 * GIB, 9 * GIB);
    silent.host = None;
    let found = run(&silent);
    assert_eq!(codes(&found), vec![(HOST_UNKNOWN, Level::Warning)]);
    assert_eq!(admission(&found, None), Admission::AuthorizationRequired);

    // An older supervisor: memory, and no CPU use or disk.
    let mut partial = windows_pc(16, 16 * GIB, 9 * GIB);
    partial.host = Some(Feed {
        cpu_busy_percent: None,
        disk_available: None,
        ..partial.host.unwrap()
    });
    let found = run(&partial);
    assert_eq!(codes(&found), vec![(HOST_UNKNOWN, Level::Warning)]);
    assert!(found.findings[0].detail.contains("CPU use, disk"));
}

#[test]
fn the_windows_pc_and_the_vm_are_judged_apart() {
    // The VM has room; the PC itself does not.
    let found = run(&windows_pc(8, 16 * GIB, GIB));
    assert_eq!(codes(&found), vec![(MEMORY_CRITICAL, Level::Blocked)]);
    assert!(found.findings[0].detail.starts_with("this PC:"));
    // The PC has room; the VM is full.
    let mut vm_full = windows_pc(8, 16 * GIB, 9 * GIB);
    vm_full.inner.memory_available = Some(100 * MIB);
    let found = run(&vm_full);
    assert_eq!(codes(&found), vec![(MEMORY_CRITICAL, Level::Blocked)]);
    assert!(found.findings[0].detail.starts_with("WSL2:"));
    // Between 10% and 20% of the PC: a warning.
    let found = run(&windows_pc(8, 16 * GIB, 3 * GIB));
    assert_eq!(codes(&found), vec![(MEMORY_LOW, Level::Warning)]);
}

#[test]
fn a_pc_sold_with_8_gb_is_not_small_and_one_under_7_gib_is() {
    // What Windows reports for 8 GB with a share kept by the graphics.
    let found = run(&windows_pc(4, 7 * GIB + 800 * MIB, 4 * GIB));
    assert_eq!(codes(&found), vec![]);
    assert_eq!(admission(&found, None), Admission::Open);
    let found = run(&windows_pc(4, 7 * GIB, 4 * GIB));
    assert_eq!(codes(&found), vec![]);
    let found = run(&windows_pc(4, 7 * GIB - MIB, 4 * GIB));
    assert_eq!(codes(&found), vec![(SMALL_MACHINE, Level::Warning)]);
    // Two processors stay small, whatever the memory.
    let found = run(&windows_pc(2, 16 * GIB, 9 * GIB));
    assert_eq!(codes(&found), vec![(SMALL_MACHINE, Level::Warning)]);
}

#[test]
fn two_processors_and_five_gigabytes_is_a_small_machine_until_measured() {
    let found = run(&windows_pc(2, 5 * GIB, 2 * GIB));
    assert_eq!(codes(&found), vec![(SMALL_MACHINE, Level::Warning)]);
    assert_eq!(admission(&found, None), Admission::AuthorizationRequired);
    // The same PC with under a gigabyte left is blocked outright.
    let found = run(&windows_pc(2, 5 * GIB, 900 * MIB));
    assert_eq!(found.level(), Level::Blocked);
}

#[test]
fn cpu_and_disk_have_a_warning_and_a_critical_line() {
    let with = |load: f64, disk: u64| {
        run(&Readings {
            inner: Inner {
                load1: Some(load),
                disk_free: Some(disk),
                ..Readings::healthy().inner
            },
            ..Readings::healthy()
        })
    };
    assert_eq!(codes(&with(7.9, 100 * GIB)), vec![]);
    assert_eq!(
        codes(&with(8.0, 100 * GIB)),
        vec![(CPU_BUSY, Level::Warning)]
    );
    assert_eq!(
        codes(&with(16.0, 100 * GIB)),
        vec![(CPU_CRITICAL, Level::Blocked)]
    );
    assert_eq!(
        codes(&with(0.1, GIB)),
        vec![(DISK_CRITICAL, Level::Blocked)]
    );

    let mut busy = windows_pc(8, 16 * GIB, 9 * GIB);
    busy.host.as_mut().unwrap().cpu_busy_percent = Some(80);
    assert_eq!(codes(&run(&busy)), vec![(CPU_BUSY, Level::Warning)]);
    busy.host.as_mut().unwrap().cpu_busy_percent = Some(97);
    assert_eq!(codes(&run(&busy)), vec![(CPU_CRITICAL, Level::Blocked)]);
    busy.host.as_mut().unwrap().cpu_busy_percent = Some(10);
    busy.host.as_mut().unwrap().disk_available = Some(GIB);
    assert_eq!(codes(&run(&busy)), vec![(DISK_CRITICAL, Level::Blocked)]);
}

#[test]
fn a_critical_condition_clears_only_past_its_recovery_line() {
    let mut latch = Latch::new();
    let mut at = |available: u64, load: f64| {
        let readings = Readings {
            inner: Inner {
                memory_available: Some(available),
                load1: Some(load),
                ..Readings::healthy().inner
            },
            ..Readings::healthy()
        };
        assess(&readings, &[], 0, &mut latch).level()
    };
    // 16 GiB: blocked under 1.6 GiB, recovers at 2.4 GiB.
    assert_eq!(at(4 * GIB, 0.1), Level::Healthy);
    assert_eq!(at(GIB, 0.1), Level::Blocked);
    assert_eq!(at(2 * GIB, 0.1), Level::Blocked, "still under recovery");
    assert_eq!(at(4 * GIB, 0.1), Level::Healthy);
    // 8 processors: blocked from load 16, recovers under 12.
    assert_eq!(at(4 * GIB, 16.0), Level::Blocked);
    assert_eq!(at(4 * GIB, 13.0), Level::Blocked);
    assert_eq!(at(4 * GIB, 11.0), Level::Warning);
    assert_eq!(at(4 * GIB, 1.0), Level::Healthy);
}

#[test]
fn consent_covers_the_risks_it_named_and_never_a_block() {
    let small = run(&windows_pc(2, 5 * GIB, 2 * GIB));
    let yes = |codes: &[&str], version: u32| Consent {
        notice_version: version,
        codes: codes.iter().map(|c| c.to_string()).collect(),
        at: 1,
        channel: "page".into(),
    };
    assert_eq!(
        admission(&small, Some(&yes(&[SMALL_MACHINE], NOTICE_VERSION))),
        Admission::Open
    );
    // Another notice, or a risk the owner was not shown: asked again.
    assert_eq!(
        admission(&small, Some(&yes(&[SMALL_MACHINE], NOTICE_VERSION + 1))),
        Admission::AuthorizationRequired
    );
    let mut busier = windows_pc(2, 5 * GIB, 2 * GIB);
    busier.host.as_mut().unwrap().cpu_busy_percent = Some(80);
    let busier = run(&busier);
    let given = yes(&[SMALL_MACHINE], NOTICE_VERSION);
    assert_eq!(
        admission(&busier, Some(&given)),
        Admission::AuthorizationRequired
    );
    assert_eq!(
        uncovered(&busier, Some(&given))
            .iter()
            .map(|f| f.code.as_str())
            .collect::<Vec<_>>(),
        vec![CPU_BUSY]
    );
    let why = Report::new(&busier, Some(given.clone()))
        .waiting_for()
        .unwrap();
    assert!(why.contains(CPU_BUSY), "{why}");
    assert!(
        why.ends_with(&format!("(already authorized: {SMALL_MACHINE})")),
        "{why}"
    );
    // Every code there is, agreed to: a block is still a block.
    let everything = yes(
        &[
            SMALL_MACHINE,
            MEMORY_LOW,
            CPU_BUSY,
            HOST_UNKNOWN,
            MEMORY_CRITICAL,
            TELEMETRY_MISSING,
            OOM_BREAKER,
        ],
        NOTICE_VERSION,
    );
    let blocked = run(&windows_pc(2, 5 * GIB, 500 * MIB));
    assert_eq!(admission(&blocked, Some(&everything)), Admission::Blocked);
    assert_eq!(
        admission(&run(&Readings::default()), Some(&everything)),
        Admission::Blocked
    );
}

#[test]
fn the_consent_of_the_contract_covers_every_warning_and_never_a_block() {
    let path = std::env::temp_dir().join(format!(
        "shutup-and-run-contract-consent-{}.sqlite",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let store = crate::store::Store::open(&path).unwrap();
    let codes: Vec<String> = WARNING_CODES.iter().map(|c| c.to_string()).collect();
    let consent = grant(&store, &codes, "contract", 7).unwrap();
    assert_eq!(consent.channel, "contract");
    // Every warning this module can raise is one the contract covers.
    let mut warned = windows_pc(2, 5 * GIB, 2 * GIB);
    warned.host.as_mut().unwrap().cpu_busy_percent = Some(80);
    let mut unknown = windows_pc(2, 5 * GIB, 900 * MIB + 2 * GIB);
    unknown.host.as_mut().unwrap().disk_available = None;
    for readings in [warned, unknown, windows_pc(16, 16 * GIB, 3 * GIB)] {
        let found = run(&readings);
        assert!(!found.findings.is_empty());
        for warning in found.of(Level::Warning) {
            assert!(
                WARNING_CODES.contains(&warning.code.as_str()),
                "{}",
                warning.code
            );
        }
        assert_eq!(admission(&found, Some(&consent)), Admission::Open);
    }
    let blocked = run(&windows_pc(2, 5 * GIB, 500 * MIB));
    assert_eq!(admission(&blocked, Some(&consent)), Admission::Blocked);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn repeated_oom_kills_pause_new_jobs_and_the_pause_ends() {
    let now = 100_000;
    let healthy = Readings::healthy();
    let at = |ooms: &[i64], now: i64| assess(&healthy, ooms, now, &mut Latch::new());
    assert_eq!(at(&[now - 10, now - 20], now).level(), Level::Healthy);
    let open = at(&[now - 10, now - 20, now - 30], now);
    assert_eq!(codes(&open), vec![(OOM_BREAKER, Level::Blocked)]);
    assert_eq!(
        breaker_until(&[now - 10, now - 20, now - 30], now),
        Some(now + 890)
    );
    // Fifteen minutes after the last one, jobs start again.
    assert_eq!(
        at(&[now - 10, now - 20, now - 30], now + 900).level(),
        Level::Healthy
    );
    // Three spread over more than the window never trip it.
    assert_eq!(
        at(&[now - 10, now - 1000, now - 2000], now).level(),
        Level::Healthy
    );
}

#[test]
fn the_load_average_is_read_and_the_notice_does_not_promise_too_much() {
    assert_eq!(load1_of("0.52 0.40 0.30 1/200 999\n"), Some(0.52));
    assert_eq!(load1_of(""), None);
    assert_eq!(load1_of("nan 0 0"), None);
    #[cfg(target_os = "linux")]
    {
        let real = Readings::read(false, std::path::Path::new("/"));
        assert!(real.inner.load1.is_some() && real.inner.memory_available.is_some());
    }
    for portuguese in [false, true] {
        let text = notice(portuguese);
        assert!(text.contains(if portuguese {
            "não o eliminam"
        } else {
            "do not remove it"
        }));
        assert!(text.contains(if portuguese { "por lei" } else { "by law" }));
    }
    for code in [
        TELEMETRY_MISSING,
        MEMORY_CRITICAL,
        DISK_CRITICAL,
        CPU_CRITICAL,
        OOM_BREAKER,
        SMALL_MACHINE,
        MEMORY_LOW,
        CPU_BUSY,
        HOST_UNKNOWN,
    ] {
        assert_ne!(label(code, false), "Unknown condition", "{code}");
        assert_ne!(label(code, true), "Condição desconhecida", "{code}");
    }
}
