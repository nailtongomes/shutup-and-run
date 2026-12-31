#!/usr/bin/env python3
"""A made-up scene for the monitor's pictures (scripts/monitor-screenshots.sh).

Two servers and one relay that answer what the monitor reads, on 127.0.0.1
only: /health, /v1/jobs?state=running and ended, /v1/repeats, /v1/diagnostics, /metrics, a
job's screen (a page in place of noVNC's), and the relay's GET /pcs. Every name, address and token here is invented: the addresses are
the documentation ranges (203.0.113.0/24, 198.51.100.0/24).

    python3 -I scripts/monitor-scene.py BASE_PORT TOKEN
        BASE_PORT     server one; BASE_PORT+1 server two; BASE_PORT+2 relay
"""
import http.server
import json
import math
import sys
import threading
import time

BASE = int(sys.argv[1])
TOKEN = sys.argv[2]
START = int(time.time())
GIB = 1024**3
MIB = 1024**2

IMAGE = "ghcr.io/example/rpa-worker:2.4"


def running(server):
    now = int(time.time())
    if server == 0:
        # One more job every other minute or so: the slots' chart moves.
        busy = (now // 70) % 3
        rows = [
            ("7f3a9c21d0e4", "invoice-1042", "client-acme", IMAGE, 312, 41_800, 610 * MIB),
            ("2b81e0aa93c7", "invoice-1043", "client-acme", IMAGE, 95, 12_300, 540 * MIB),
            ("c4d29f7710b8", "report-weekly", "reports", "ghcr.io/example/reports:1.8", 48, 5_100, 220 * MIB),
            ("0a6be2c95f13", "invoice-1044", "client-acme", IMAGE, 20, 2_400, 310 * MIB),
        ][: 2 + min(busy, 2)]
    else:
        rows = [("e91c03f6a5d2", "scrape-prices-77", "shop-sync", "ghcr.io/example/scraper:3.1", 140, 22_000, 380 * MIB)]
    names = {"invoice-1042": "Robot NF 1", "invoice-1043": "Robot NF 2", "report-weekly": "Weekly report"}
    return [
        {
            "id": f"{job_id}5e6f7a8b9c0d1e2f",
            "job_key": key,
            "label": names.get(key),
            "concurrency_key": ckey,
            "image": image,
            "phase": "running",
            "started_at": now - age,
            "cpu_ms": cpu,
            "memory_peak_bytes": mem,
        }
        for job_id, key, ckey, image, age, cpu, mem in rows
    ]


def repeats(server):
    """Server one keeps filing queues in repetition (0.2.60): one runs now
    (the first job), one waits its interval, one is owed a slot, one gives
    its turn (0.2.63); each has a name (0.2.68)."""
    if server != 0:
        return []
    now = int(time.time())
    plan = {"after_secs": 300, "night_hours": "23-04", "night_after_secs": 1800}
    one = lambda rid, key, state, runs, job, ended_ago, nxt, label=None: {  # noqa: E731
        "id": rid, "revision": 0, "stats": {"finished_24h": 5} if key == "queue-x" else None, "job_key": key, "label": label, "image": IMAGE, "concurrency_key": key,
        "repeat": plan, "created_at": now - 2 * 86400, "state": state, "runs": runs, "runs_today": runs % 40,
        "failures": 0, "job": job, "last_started_at": now - ended_ago - 41,
        "last_ended_at": None if state == "running" else now - ended_ago,
        "last_exit_code": None if state == "running" else 0,
        "last_reason": None if state == "running" else "exited",
        "next_at": None if state == "running" else now + nxt, "note": None,
    }
    return [
        one("r0a2c4e6f8b1d3f5", "invoice-1042", "running", 87, "7f3a9c21d0e45e6f7a8b9c0d1e2f", 0, 0, "Robot NF 1"),
        one("r1d4e8a0c2f6b9e3", "queue-x", "interval", 412, "9d2e4f6a8b0c1d3e5f7a9b1c", 95, 230, "Filing queue X"),
        one("r9c1e3a5b7d0f2a4", "queue-z", "waiting", 51, "5b7d9f1a3c5e7a9b1d3f5a7c", 30, -5, "Filing queue Z"),
        one("r2e4a6c8d0f1b3d5", "inbox-sync", "yielding", 1203, "1a3c5e7a9b1d3f5a7c9e1b3d", 60, -20, "Inbox sync"),
    ]


def ended(limit):
    now = int(time.time())
    out = []
    for i in range(min(limit, 20)):
        bad = i in (2, 9)
        took = 180 + (i * 37) % 300
        out.append(
            {
                "id": f"{(0x5a17 + i * 7919):012x}a1b2c3d4e5f6a7b8",
                "job_key": f"invoice-{1041 - i}",
                "concurrency_key": "client-acme" if i % 3 else "reports",
                "image": IMAGE,
                "started_at": now - 600 - i * 420 - took,
                "ended_at": now - 600 - i * 420,
                "duration_secs": took,
                "exit_code": 1 if bad else 0,
                "reason": "exited",
                "oom_killed": False,
                "cpu_ms": took * 300,
                "memory_peak_bytes": (480 + i * 11) * MIB,
            }
        )
    return out


def health(server):
    t = int(time.time()) - START
    wave = math.sin(t / 40)
    jobs = len(running(server))
    total = 4 if server == 0 else 2
    return {
        "status": "ok",
        "draining": False,
        "slots_total": total,
        "slots_used": jobs,
        "slots_free": total - jobs,
        "mode": "jobs",
        "quick_scripts": server == 0,
        "version": "0.2.47",
        "repeats": len(repeats(server)),
        "repeats_waiting": 1 if server == 0 else 0,
        "machine": {
            "profile": "server",
            "cpus": 8 if server == 0 else 4,
            "load1": round(2.4 + wave, 2) if server == 0 else 0.9,
            "memory_total_bytes": (32 if server == 0 else 16) * GIB,
            "memory_available_bytes": int(((17 if server == 0 else 11) + 2 * wave) * GIB),
            "min_free_memory_bytes": 4 * GIB,
            "disk_free_bytes": (182 if server == 0 else 64) * GIB,
            "min_free_disk_bytes": 20 * GIB,
            "last_cleanup": {"at": int(time.time()) - 5400, "images": 3, "freed_bytes": 2 * GIB},
        },
    }


METRICS = """# made up
shutup_and_run_jobs_ended{reason="exited"} 1284
shutup_and_run_jobs_ended{reason="timeout"} 6
shutup_and_run_refusals_total{reason="concurrency_key_busy"} 11
shutup_and_run_image_prepared_timestamp_seconds{image="ghcr.io/example/rpa-worker:2.4"} %d
shutup_and_run_image_prepared_timestamp_seconds{image="ghcr.io/example/reports:1.8"} %d
shutup_and_run_pull_seconds_count 4
shutup_and_run_pull_seconds_sum 38.2
shutup_and_run_start_seconds_count 1290
shutup_and_run_start_seconds_sum 2193
"""


def diagnostics(server):
    """A server's look at its host (0.2.61): the first one has an old
    Selenium Grid open to the world, beside its jobs."""
    now = int(time.time())
    if server != 0:
        return {"version": "0.2.61", "collected_at": now, "supported": True, "status": "ok",
                "cpu": {"cpus": 4, "sample_secs": 2, "used_cpus": 0.4, "jobs_cpus": 0.3,
                        "containers_cpus": 0.0, "host_cpus": 0.1, "top": []},
                "containers": {"jobs_running": 1, "others_running": 0, "others_stopped": 0, "others": []},
                "listeners": [{"port": 22, "bind": "any", "process": "sshd"}],
                "persistence": {"entries": ["account:root"], "count": 1},
                "memory": {"oom_kills": 0}, "findings": []}
    return {
        "version": "0.2.61", "collected_at": now, "supported": True, "status": "critical",
        "cpu": {"cpus": 16, "sample_secs": 2, "used_cpus": 6.2, "jobs_cpus": 5.1, "containers_cpus": 0.9,
                "host_cpus": 0.2, "top": [
                    {"pid": 4101, "name": "chrome", "where": "job", "image": "ghcr.io/example/rpa-robot:2.1",
                     "root": False, "cpu_percent": 96.5, "memory_bytes": 612_000_000},
                    {"pid": 2210, "name": "java", "where": "container", "image": "selenium/standalone-chrome:4",
                     "root": True, "cpu_percent": 88.0, "memory_bytes": 905_000_000},
                    {"pid": 4180, "name": "python3", "where": "job", "image": "ghcr.io/example/rpa-robot:2.1",
                     "root": False, "cpu_percent": 41.2, "memory_bytes": 210_000_000}]},
        "containers": {"jobs_running": 5, "others_running": 1, "others_stopped": 0, "others": [
            {"id": "3f9a1c2b7d10", "image": "selenium/standalone-chrome:4", "running": True, "privileged": False,
             "published": [{"port": 4444, "bind": "any"}], "log_bytes": 52_000_000, "log_bounded": False}]},
        "listeners": [{"port": 22, "bind": "any", "process": "sshd"},
                      {"port": 4444, "bind": "any", "process": "docker-proxy",
                       "image": "selenium/standalone-chrome:4", "service": "selenium-grid"},
                      {"port": 8787, "bind": "any", "process": "shutup-and-run"}],
        "memory": {"swap_used_bytes": 0, "pressure_some_avg300": 0.4, "oom_kills": 0},
        "persistence": {"entries": ["account:root", "account:ops", "systemd:shutup-and-run.service#a1b2c3d4"],
                        "count": 3},
        "findings": [
            {"code": "HOST_PORT_SENSITIVE", "severity": "critical", "subject": "4444",
             "evidence": {"port": 4444, "bind": "any", "service": "selenium-grid",
                          "reachable_from_outside": "not checked"},
             "detail": {"process": "docker-proxy", "image": "selenium/standalone-chrome:4"},
             "hint": "A service that answers without a password listens beyond loopback."},
            {"code": "HOST_CONTAINER_FOREIGN", "severity": "notice", "subject": "",
             "evidence": {"running": 1, "stopped": 0}, "detail": {"images": ["selenium/standalone-chrome:4"]},
             "hint": "Containers that are not jobs run on this server."}],
    }


def pcs():
    now = int(time.time())
    up = lambda pc_id, frm, since, users, sent, version="0.2.47": {  # noqa: E731
        "id": pc_id, "connected": True, "version": version, "waiting": None, "from": frm,
        "connected_secs": since, "users": users, "idle": 4, "open": users * 3,
        "streams": users * 2, "busy": 0, "busy_secs_ago": None, "seen_secs_ago": 2,
        "sent_bytes": sent, "received_bytes": sent // 9, "public": False,
        "suspended": False, "flags": [], "ports": {}, "users_hour": users,
    }
    waiting = up("reception-pc", "198.51.100.23", 7200, 0, 40 * MIB)
    waiting["waiting"] = {"code": "BATTERY_LOW", "resumes_secs": None}
    return {
        "pcs": [
            up("office-pc-01", "203.0.113.41", 3 * 86400 + 4000, 3, 2 * GIB + 300 * MIB),
            up("shop-laptop", "203.0.113.77", 5 * 3600, 1, 410 * MIB),
            waiting,
        ],
        "suspects": [],
    }, now


class Handler(http.server.BaseHTTPRequestHandler):
    server_index = 0

    def log_message(self, *args):
        pass

    def send(self, body, kind="application/json", status=200):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.headers.get("Authorization") != f"Bearer {TOKEN}":
            self.send_response(401)
            self.end_headers()
            return
        n = self.server_index
        path = self.path
        if n == 2 and path == "/pcs":
            return self.send(pcs()[0])
        if path == "/health":
            return self.send(health(n))
        if path.startswith("/v1/jobs?state=running"):
            jobs = running(n)
            h = health(n)
            return self.send({"state": "running", "slots_total": h["slots_total"],
                              "slots_used": len(jobs), "slots_free": h["slots_free"], "jobs": jobs})
        if path.startswith("/v1/jobs?state=ended"):
            limit = int(path.rsplit("limit=", 1)[-1]) if "limit=" in path else 50
            return self.send({"state": "ended", "jobs": ended(limit) if n == 0 else ended(limit)[:6]})
        # A job, and its log (0.3.0): a few lines.
        if path.startswith("/v1/jobs/") and "/" not in path[len("/v1/jobs/"):]:
            job = path.split("/")[3].split("?")[0]
            run = next((j for j in running(n) if j["id"] == job), None)
            past = None if run else next((j for j in ended(500) if j["id"] == job), None)
            if "logs=" not in path and not run and not past:
                return self.send({"id": job, "status": "not_found"}, status=404)
            body = {"id": job, "status": "running" if run else "exited",
                    "job_key": (run or past or {}).get("job_key"),
                    "ended_at": None if run else (past or {}).get("ended_at", int(time.time()) - 60),
                    "reason": None if run else "exited", "exit_code": None if run else 0}
            if "logs=" in path:
                body["logs"] = "portal: signed in\nqueue: 14 documents\nnf 3141: saved\n"
            if "logs=all" in path:
                body["logs_from"] = "job" if run else "file"
            return self.send(body)
        # A file of a robot's folder (1.2.0), for a client's link.
        if path == "/v1/files/file?robot=ACME-1&path=out%2Fmar%C3%A7o.csv":
            body = b"a;b\n1;2\n"
            self.send_response(200)
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        # A job's screen (the web panel's pictures): a page in place of
        # noVNC's, no WebSocket.
        if path.startswith("/v1/jobs/") and "/screen" in path:
            job = path.split("/")[3]
            if path.endswith("/screen"):
                return self.send({"id": job, "screen": "ready"})
            page = ("<!doctype html><title>noVNC</title><body style='margin:0;background:#1d2733;"
                    "color:#cfe3ff;font:20px sans-serif;display:grid;place-items:center;height:100vh'>"
                    f"<p>screen of job {job} (made up)</p>")
            return self.send(page.encode(), "text/html")
        if path == "/v1/diagnostics":
            return self.send(diagnostics(n))
        if "/environment" in path:
            rid = path.split("/")[3]
            env = {"COMPUTERNAME": "Filing queue X", "PORTAL_URL": "https://portal.example/login",
                   "PORTAL_PASSWORD": "demo-portal-password", "QUEUE": "invoices",
                   "WEBHOOK": "https://hooks.example/run?key=demo-portal-password"}
            body = {"id": rid, "revision": 0, "edit_id": None, "names": sorted(env), "request": {
                "image": IMAGE, "timeout_secs": 1800, "cpu": 1, "memory": "1g", "shm": None,
                "concurrency_key": "queue-x", "command_args": None, "callback": True}}
            if "values=true" in path:
                body["env"] = env
            return self.send(body)
        if path.startswith("/v1/repeats"):
            return self.send({"limit": health(n)["slots_total"], "waiting": 0, "repeats": repeats(n)})
        if path == "/metrics":
            now = int(time.time())
            return self.send((METRICS % (now - 86400, now - 3 * 86400)).encode(), "text/plain")
        self.send_response(404)
        self.end_headers()


def serve(index):
    handler = type(f"H{index}", (Handler,), {"server_index": index})
    http.server.ThreadingHTTPServer(("127.0.0.1", BASE + index), handler).serve_forever()


for i in (0, 1, 2):
    threading.Thread(target=serve, args=(i,), daemon=True).start()
print(f"scene: servers on {BASE} and {BASE + 1}, relay on {BASE + 2}", flush=True)
threading.Event().wait()
