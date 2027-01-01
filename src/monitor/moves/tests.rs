use super::*;
use crate::api::tests::{prepared, server_harness, Harness, WORKER};
use crate::monitor::tests::{answer, local, temp_dir};
use axum::Router;

/// Two servers with the whole router of each, and a monitor over them.
struct Fleet {
    dir: PathBuf,
    monitor: Arc<Monitor>,
    app: Router,
    a: Harness,
    b: Harness,
}

async fn fleet(name: &str, slots: usize) -> Fleet {
    fleet_with(name, slots, "").await
}

/// `extra` goes in both servers' config, `DIR` as a folder of each.
async fn fleet_with(name: &str, slots: usize, extra: &str) -> Fleet {
    let dir = temp_dir(name);
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let config = |of: &str| extra.replace("DIR", &dir.join(of).display().to_string());
    let (a, b) = (
        server_harness(slots, &config("a")),
        server_harness(slots, &config("b")),
    );
    for (name, h) in [("vm-1", &a), ("vm-2", &b)] {
        prepared(&h.app, WORKER).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = h.app.clone();
        tokio::spawn(async move { axum::serve(listener, served).await });
        let add = json!({"name": name, "url": url, "token": "test-token-value-ok"});
        let (status, said) = answer(&app, local("POST", "/api/servers", Some(add))).await;
        assert_eq!(status, StatusCode::OK, "{said}");
    }
    monitor.poll_all().await;
    Fleet {
        dir,
        monitor,
        app,
        a,
        b,
    }
}

const SECRET: &str = "fake-secret-value";

impl Fleet {
    /// A repeat on `vm-1`: its id.
    async fn repeat(&self, plan: Value) -> String {
        let body = json!({"image": WORKER, "job_key": "acme_daily", "command": ["run", SECRET],
                "env": {"PASSWORD": SECRET, "COMPUTERNAME": "Robot 1"}, "memory": "50m",
                "callback_url": "https://example.com/hook?key=fake", "metadata": {"client": "Acme"},
                "repeat": plan});
        let post = reqwest::Method::POST;
        let made = self
            .monitor
            .call_json("vm-1", post, "/v1/jobs", Some(body))
            .await
            .unwrap()
            .1;
        self.a.launcher.settled().await;
        self.monitor.poll_all().await;
        let id = made["repeat_id"].as_str().or(made["id"].as_str());
        id.unwrap().to_string()
    }
    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let (status, said) = answer(&self.app, local("POST", path, Some(body))).await;
        assert!(!said.to_string().contains("fake"), "{said}");
        (status, said)
    }
    async fn go(&self, id: &str, test: bool, cancel: bool) -> (StatusCode, Value) {
        let of = |name: &str| self.monitor.server(name).unwrap().identity();
        self.post(
            "/api/repeats/move",
            json!({"name": "vm-1", "id": id, "binding": of("vm-1"), "to": "vm-2",
                    "to_binding": of("vm-2"), "test": test, "cancel": cancel}),
        )
        .await
    }
    async fn act(&self, id: &str, act: &str) -> StatusCode {
        let body = json!({"name": "vm-1", "id": id, "act": act});
        self.post("/api/repeats/move/act", body).await.0
    }
    async fn tick(&self) -> String {
        self.monitor.moves_tick(crate::status::now_unix()).await;
        self.phase()
    }
    fn phase(&self) -> String {
        let view = self.monitor.moves_view();
        view[0]["phase"].as_str().unwrap_or("none").to_string()
    }
    fn why(&self) -> Value {
        self.monitor.moves_view()[0]["why"].clone()
    }
    /// The only repeat of a server: its state and its row.
    fn only(h: &Harness) -> Option<crate::store::RepeatRow> {
        let mut rows = h.launcher.store().repeats().unwrap();
        assert!(rows.len() <= 1);
        rows.pop()
    }
    fn paused(h: &Harness) -> bool {
        Self::only(h).unwrap().paused_until > 1_700_000_000
    }
    /// Runs that have not ended, on both.
    async fn running(&self) -> [usize; 2] {
        for h in [&self.a, &self.b] {
            crate::repeat::pass(&h.launcher).await;
            h.launcher.settled().await;
        }
        [
            self.a.launcher.unfinished().await.unwrap().len(),
            self.b.launcher.unfinished().await.unwrap().len(),
        ]
    }
    async fn end_run(&self) {
        let running = self.a.launcher.unfinished().await.unwrap();
        let id = &running[0].0.job.id;
        self.a.mock.stop(id, 0).await;
        self.a.launcher.job(id, false).await.unwrap();
    }
}

impl Drop for Fleet {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test]
async fn a_repeat_moves_whole_once_its_run_ended_and_never_runs_twice() {
    let f = fleet("move-whole", 2).await;
    let id = f.repeat(json!({"after_secs": 60})).await;
    let before = Fleet::only(&f.a).unwrap();
    assert_eq!(f.running().await, [1, 0]);
    let pushed = json!({"env": {"PASSWORD": "{{kv.PORTAL}}"}});
    f.monitor
        .note_sent_for_test("vm-1", &[&id], 1, pushed.clone());
    let (status, said) = f.go(&id, false, false).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(said["moves"][0]["name"], "Robot 1");
    assert!(Fleet::paused(&f.b), "the copy is made paused");
    assert_eq!(f.running().await, [1, 0]);
    assert_eq!(f.tick().await, "waiting");
    assert!(Fleet::paused(&f.a));
    // A monitor that restarts goes on, and its file has no secret.
    let file = std::fs::read_to_string(f.dir.join(FILE)).unwrap();
    assert!(!file.contains(SECRET) && !file.contains("example.com"));
    assert_eq!(read(&f.dir).len(), 1);
    assert_eq!(f.tick().await, "waiting");
    assert_eq!(f.running().await, [1, 0], "the run goes to its end");
    f.end_run().await;
    assert_eq!(f.tick().await, "done");
    assert!(Fleet::only(&f.a).is_none());
    assert_eq!(f.running().await, [0, 1]);
    // As it was: the request, the plan and the key.
    let after = Fleet::only(&f.b).unwrap();
    let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    assert_eq!(read(&after.request), read(&before.request));
    assert_eq!(read(&after.plan), read(&before.plan));
    assert_eq!(after.job_key.as_deref(), Some("acme_daily"));
    let reuse = f.monitor.sent_as(Some("vm-2"), &after.id).unwrap();
    assert_eq!(reuse.request, pushed, "Reuse finds it on the new server");
    let spec = f.b.mock.specs().await.pop().unwrap();
    assert!(spec.env.contains(&format!("PASSWORD={SECRET}")));
    assert_eq!(f.act(&id, "keep").await, StatusCode::CONFLICT);
    assert_eq!(f.act(&id, "close").await, StatusCode::OK);
    assert_eq!(f.phase(), "none");
}

#[tokio::test]
async fn a_test_there_comes_back_or_stays() {
    let f = fleet("move-test", 2).await;
    let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
    for stays in [false, true] {
        assert_eq!(f.go(&id, true, false).await.0, StatusCode::OK);
        assert_eq!(f.go(&id, true, false).await.1["why"], "BUSY");
        assert_eq!(f.tick().await, "testing");
        assert!(Fleet::paused(&f.a) && !Fleet::paused(&f.b));
        let copy = Fleet::only(&f.b).unwrap().id;
        let (m, hides) = (&f.monitor, ("vm-1", "vm-2"));
        assert!(m.move_hides(hides.0, &id) && !m.move_hides(hides.1, &copy));
        assert!(m.move_holds("vm-1", &id) && !m.move_holds("vm-2", &copy));
        assert_eq!(f.act(&id, "close").await, StatusCode::CONFLICT);
        let act = if stays { "keep" } else { "back" };
        assert_eq!(f.act(&id, act).await, StatusCode::OK);
        if stays {
            assert_eq!(f.tick().await, "done");
            assert!(Fleet::only(&f.a).is_none());
            assert!(!Fleet::paused(&f.b));
        } else {
            assert_eq!(f.tick().await, "back");
            assert!(Fleet::only(&f.b).is_none());
            assert!(!Fleet::paused(&f.a));
        }
    }
}

#[tokio::test]
async fn a_refusal_there_changes_nothing_here() {
    let f = fleet("move-refused", 1).await;
    let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
    let before = Fleet::only(&f.a).unwrap();
    // The image is not there.
    f.b.launcher.settled().await;
    f.b.clock.set(1_700_000_000 + 60 * 86_400);
    let clean = Some(json!({}));
    let post = reqwest::Method::POST;
    let cleaned = f
        .monitor
        .call_json("vm-2", post.clone(), "/v1/maintenance/cleanup", clean)
        .await;
    assert_eq!(cleaned.unwrap().0, 200);
    assert_eq!(f.b.mock.removed_images().await, [WORKER]);
    assert_eq!(f.go(&id, false, false).await.1["why"], "NO_IMAGE");
    prepared(&f.b.app, WORKER).await;
    // Its name is taken there.
    let same = json!({"image": WORKER, "job_key": "acme_daily", "repeat": {"cron": "0 4 * * *"}});
    let made = f
        .monitor
        .call_json("vm-2", post, "/v1/jobs", Some(same))
        .await;
    assert_eq!(made.unwrap().0, 201);
    assert_eq!(f.go(&id, false, false).await.1["why"], "NAME_TAKEN");
    assert_eq!(Fleet::only(&f.a).unwrap(), before);
    assert_eq!(f.phase(), "none");
}

#[tokio::test]
async fn what_a_person_did_meanwhile_undoes_the_move() {
    let f = fleet("move-undone", 2).await;
    let id = f.repeat(json!({"after_secs": 60})).await;
    let manage = format!("/v1/repeats/{id}/manage");
    for (edit, why) in [
        (json!({"revision": 1, "paused": false}), "RESUMED"),
        (
            json!({"revision": 3, "metadata": {"client": "Beta"}}),
            "EDITED",
        ),
    ] {
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        assert_eq!(f.tick().await, "waiting");
        let post = reqwest::Method::POST;
        let done = f.monitor.call_json("vm-1", post, &manage, Some(edit)).await;
        assert_eq!(done.unwrap().0, 200);
        assert_eq!(f.tick().await, "failed");
        assert_eq!(f.why(), why);
        assert!(Fleet::only(&f.b).is_none());
        assert!(!Fleet::paused(&f.a), "it goes on here");
    }
    // The person gives up, with its run going on.
    assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
    assert_eq!(f.tick().await, "waiting");
    assert_eq!(f.act(&id, "back").await, StatusCode::OK);
    assert_eq!(f.tick().await, "back");
    assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
    assert_eq!(f.running().await, [1, 0]);
    // Its run cancelled instead of waited for.
    assert_eq!(f.go(&id, true, true).await.0, StatusCode::OK);
    for _ in 0..50 {
        if f.tick().await == "testing" {
            break;
        }
        let _ = f.a.launcher.reap_once().await;
    }
    assert_eq!(f.phase(), "testing");
    assert_eq!(f.running().await, [0, 1]);
}

#[tokio::test]
async fn one_the_person_had_paused_stays_paused_there() {
    let f = fleet("move-paused", 2).await;
    let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
    // The servers' clock is the past: an end after the monitor's now.
    let until = crate::status::now_unix() + 86_400;
    let edit = json!({"revision": 0, "paused": true, "until": until});
    let path = format!("/v1/repeats/{id}/manage");
    let post = reqwest::Method::POST;
    let paused = f.monitor.call_json("vm-1", post, &path, Some(edit)).await;
    assert_eq!(paused.unwrap().0, 200);
    assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
    assert_eq!(f.tick().await, "done");
    assert!(Fleet::only(&f.a).is_none());
    assert_eq!(Fleet::only(&f.b).unwrap().paused_until, until);
}

/// The other server stops answering: nothing runs twice, the person may
/// still give up, and what cannot be asked now is asked again.
#[tokio::test]
async fn a_server_that_does_not_answer_is_asked_again() {
    let f = fleet("move-trouble", 2).await;
    let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
    assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
    let good = f.monitor.server("vm-2").unwrap();
    let elsewhere = |url: &str| {
        let mut book = f.monitor.book.lock().unwrap();
        let s = book.servers.iter_mut().find(|s| s.name == "vm-2").unwrap();
        s.url = url.to_string();
        let binding = s.identity();
        drop(book);
        f.monitor.moves.lock().unwrap()[0].to_binding = binding;
        f.monitor.forget_reader("vm-2");
    };
    elsewhere("http://127.0.0.1:9");
    assert_eq!(f.tick().await, "starting");
    assert!(!f.monitor.moves_view()[0]["trouble_since"].is_null());
    assert!(Fleet::paused(&f.a) && Fleet::paused(&f.b));
    assert_eq!(f.act(&id, "back").await, StatusCode::OK);
    assert_eq!(f.tick().await, "undoing");
    assert!(Fleet::paused(&f.a), "not before the copy is gone");
    elsewhere(&good.url);
    assert_eq!(f.tick().await, "back");
    assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
    // Another machine under that name: nothing is asked of it.
    assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
    f.monitor.moves.lock().unwrap()[0].to_binding = "other".into();
    assert_eq!(f.tick().await, "failed");
    assert_eq!(f.why(), "TARGET_CHANGED");
}

const FILES: &str = "robot_files = true\nrobot_files_dir = 'DIR'";

/// A repeat of `Robot 1` that keeps files on `vm-1`, and what it has.
async fn with_files(f: &Fleet) -> (String, PathBuf, PathBuf) {
    for h in [&f.a, &f.b] {
        h.launcher.watch_files(true).await;
    }
    let body = json!({"image": WORKER, "job_key": "acme_daily", "files": true,
            "env": {"COMPUTERNAME": "Robot 1", "PASSWORD": SECRET}, "repeat": {"after_secs": 60}});
    let post = reqwest::Method::POST;
    let made = f.monitor.call_json("vm-1", post, "/v1/jobs", Some(body));
    let made = made.await.unwrap().1;
    assert_eq!(f.running().await, [1, 0]);
    f.monitor.poll_all().await;
    let of = |server: &str| f.dir.join(server).join("robots/Robot 1");
    let here = of("a");
    std::fs::create_dir_all(here.join("keep/março")).unwrap();
    std::fs::write(here.join("checkpoint"), "41").unwrap();
    std::fs::write(here.join("keep/março/a b&c.csv"), vec![7u8; 300_000]).unwrap();
    std::fs::write(here.join("keep/empty"), "").unwrap();
    let id = made["repeat_id"].as_str().or(made["id"].as_str());
    (id.unwrap().to_string(), here, of("b"))
}

#[tokio::test]
async fn a_robots_files_go_with_its_repeat_before_it_starts_there() {
    let f = fleet_with("move-files", 2, FILES).await;
    let (id, here, there) = with_files(&f).await;
    #[cfg(unix)]
    std::os::unix::fs::symlink("checkpoint", here.join("lock")).unwrap();
    assert_eq!(f.go(&id, true, false).await.1["why"], "FILES_TEST");
    // Files of that robot are there already: a person looks first.
    std::fs::create_dir_all(&there).unwrap();
    std::fs::write(there.join("old"), "1").unwrap();
    assert_eq!(f.go(&id, false, false).await.1["why"], "FILES_THERE");
    std::fs::remove_file(there.join("old")).unwrap();
    let (status, said) = f.go(&id, false, false).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(said["moves"][0]["files"], true);
    assert_eq!(said["moves"][0]["left_behind"], u64::from(cfg!(unix)));
    assert_eq!(f.tick().await, "waiting");
    // What its last run writes goes too.
    std::fs::write(here.join("checkpoint"), "42").unwrap();
    assert!(!there.join("checkpoint").exists(), "not while it runs");
    f.end_run().await;
    assert_eq!(f.tick().await, "done", "{}", f.monitor.moves_view());
    assert!(Fleet::only(&f.a).is_none());
    let read = |path: &str| std::fs::read(there.join(path)).unwrap();
    assert_eq!(read("checkpoint"), b"42");
    assert_eq!(read("keep/março/a b&c.csv"), vec![7u8; 300_000]);
    assert_eq!(read("keep/empty"), b"");
    assert!(std::fs::symlink_metadata(there.join("lock")).is_err());
    assert!(here.join("checkpoint").exists(), "those here stay");
    assert_eq!(f.running().await, [0, 1]);
    assert!(!f.monitor.moves_view().to_string().contains(SECRET));
}

#[tokio::test]
async fn files_that_do_not_go_whole_undo_the_move() {
    let f = fleet_with("move-files-undone", 2, FILES).await;
    let (id, here, there) = with_files(&f).await;
    // Its last run left more than goes along.
    assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
    assert_eq!(f.tick().await, "waiting");
    let big = std::fs::File::create(here.join("big")).unwrap();
    big.set_len(files::MOST_BYTES + 1).unwrap();
    f.end_run().await;
    assert_eq!(f.tick().await, "failed");
    assert_eq!(f.why(), "FILES_BIG");
    assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
    assert!(!there.exists());
    f.monitor.poll_all().await;
    assert_eq!(f.go(&id, false, false).await.1["why"], "FILES_BIG");
    std::fs::remove_file(here.join("big")).unwrap();

    // Somebody's file is there when it is about to go: it is left alone.
    f.a.clock.set(1_700_000_000 + 1000);
    assert_eq!(f.running().await, [1, 0], "its next run");
    assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
    assert_eq!(f.tick().await, "waiting");
    std::fs::create_dir_all(&there).unwrap();
    std::fs::write(there.join("theirs"), "1").unwrap();
    f.end_run().await;
    assert_eq!(f.tick().await, "failed");
    assert_eq!(f.why(), "FILES_THERE");
    assert!(there.join("theirs").exists() && !there.join("checkpoint").exists());
    assert!(!Fleet::paused(&f.a));
    std::fs::remove_dir_all(&there).unwrap();

    // Given up once files went: what the move sent there goes.
    f.a.clock.set(1_700_000_000 + 2000);
    assert_eq!(f.running().await, [1, 0], "its next run");
    assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
    assert_eq!(f.tick().await, "waiting");
    std::fs::create_dir_all(&there).unwrap();
    std::fs::write(there.join("checkpoint"), "4").unwrap();
    {
        let mut moves = f.monitor.moves.lock().unwrap();
        let m = moves.iter_mut().find(|m| !m.phase.ended()).unwrap();
        (m.phase, m.sent_files) = (Phase::Copying, true);
    }
    assert_eq!(f.act(&id, "back").await, StatusCode::OK);
    assert_eq!(f.tick().await, "back");
    assert!(!there.exists() && here.join("checkpoint").exists());
    assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
}
