#!/usr/bin/env python3
"""How much CPU and memory the web panel (`monitor web`) needs: a hand test,
not CI. Python 3 standard library only.

It starts SERVERS stand-in servers on 127.0.0.1 (plain HTTP, which the
monitor allows to this machine only), each with JOBS running jobs that
print LINES lines; writes their list to a fresh folder; makes the
administrator's credential; starts the panel; makes one client link per
server; and then, for SECS seconds, plays one administrator on the whole
page (/api/state every 5 s, as the page does) and VIEWERS clients spread
over the links (the client page: its state every 15 s, and a job's log
every 5 s for LOGS of them). It prints the panel's memory (resident now and
its peak) and its CPU, every 10 seconds and at the end.

    cargo build --release --locked
    python3 tests/monitor/web-load.py target/release/shutup-and-run \
        --servers 32 --jobs 20 --viewers 200 --logs 0.5 --secs 120

Nothing here is a secret: the tokens are made up and the folder is
temporary.
"""
import argparse
import http.client
import http.server
import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
import threading
import time

TOKEN = "load-test-token-not-a-secret"


def stand_in(jobs, lines):
    """A handler class answering what the monitor reads of a server."""
    started = int(time.time()) - 600
    running = [
        {"id": f"job-{i:04d}", "image": "ghcr.io/owner/selenium-worker:1", "job_key": f"key-{i}",
         "concurrency_key": None, "phase": "running", "started_at": started + i,
         "cpu_ms": 1000 * i, "memory_peak_bytes": 300 * 1024 * 1024, "network_bytes": 12345,
         "pull_done_bytes": None, "pull_total_bytes": None}
        for i in range(jobs)
    ]
    ended = [
        {"id": f"old-{i:04d}", "image": "ghcr.io/owner/selenium-worker:1", "job_key": f"old-{i}",
         "concurrency_key": None, "started_at": started - 900, "ended_at": started - 300,
         "duration_secs": 600, "exit_code": 0, "reason": "exited", "cpu_ms": 9000,
         "memory_peak_bytes": 300 * 1024 * 1024, "network_bytes": 1000, "disk_bytes": None}
        for i in range(20)
    ]
    log = [f"2026-12-05T10:00:{n % 60:02d}Z step {n}: filling the form of the case 0000000-00.0000.0.00.0000 page {n}" for n in range(lines)]
    health = json.dumps({"status": "ok", "draining": False, "slots_total": 75, "slots_used": jobs, "slots_free": 75 - jobs, "mode": "jobs",
                         "machine": {"profile": "server", "cpus": 8, "load1": 2.5, "memory_total_bytes": 32 << 30, "memory_available_bytes": 20 << 30,
                                     "min_free_memory_bytes": 2 << 30, "disk_free_bytes": 100 << 30, "min_free_disk_bytes": 5 << 30,
                                     "shortage": None, "last_cleanup": None}}).encode()
    metrics = b"# HELP shutup_and_run_slots_used slots\nshutup_and_run_slots_used %d\n" % jobs

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def answer(self, body, kind="application/json", status=200):
            self.send_response(status)
            self.send_header("content-type", kind)
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.headers.get("authorization") != f"Bearer {TOKEN}":
                return self.answer(b"{}", status=401)
            path = self.path
            if path == "/health":
                return self.answer(health)
            if path == "/metrics":
                return self.answer(metrics, "text/plain")
            if path == "/v1/jobs?state=running":
                return self.answer(json.dumps({"state": "running", "slots_total": 75, "slots_used": jobs, "slots_free": 75 - jobs, "jobs": running}).encode())
            if path.startswith("/v1/jobs?state=ended"):
                return self.answer(json.dumps({"state": "ended", "limit": 20, "jobs": ended}).encode())
            if path.startswith("/v1/jobs/") and path.endswith("?logs=true"):
                job = path[len("/v1/jobs/"):-len("?logs=true")]
                return self.answer(json.dumps({"id": job, "state": "running", "logs": log}).encode())
            return self.answer(b'{"error":"not found"}', status=404)

    return Handler


def start_servers(count, jobs, lines):
    out = []
    for _ in range(count):
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), stand_in(jobs, lines))
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        out.append(server.server_address[1])
    return out


def request(port, method, path, cookie=None, body=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    headers = {"host": f"127.0.0.1:{port}", "user-agent": "web-load.py"}
    if cookie:
        headers["cookie"] = cookie
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers.update({"content-type": "application/json", "origin": f"http://127.0.0.1:{port}", "sec-fetch-site": "same-origin"})
    conn.request(method, path, body=data, headers=headers)
    response = conn.getresponse()
    payload = response.read()
    conn.close()
    return response.status, response.getheader("set-cookie"), response.getheader("location"), payload


def usage_of(pid):
    with open(f"/proc/{pid}/status") as f:
        status = dict(line.split(":", 1) for line in f if ":" in line)
    with open(f"/proc/{pid}/stat") as f:
        fields = f.read().rsplit(")", 1)[1].split()
    ticks = os.sysconf("SC_CLK_TCK")
    cpu = (int(fields[11]) + int(fields[12])) / ticks
    kib = lambda key: int(status[key].split()[0])
    return kib("VmRSS"), kib("VmHWM"), cpu, int(status["Threads"])


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("binary")
    ap.add_argument("--servers", type=int, default=10)
    ap.add_argument("--jobs", type=int, default=20, help="running jobs per server")
    ap.add_argument("--lines", type=int, default=200, help="lines of each job's log")
    ap.add_argument("--viewers", type=int, default=50)
    ap.add_argument("--logs", type=float, default=0.5, help="share of viewers with a log open")
    ap.add_argument("--secs", type=int, default=60)
    ap.add_argument("--port", type=int, default=18789)
    args = ap.parse_args()

    ports = start_servers(args.servers, args.jobs, args.lines)
    folder = tempfile.mkdtemp(prefix="sar-web-load-")
    servers = [{"name": f"s{i:02d}", "url": f"http://127.0.0.1:{p}", "token": TOKEN} for i, p in enumerate(ports)]
    with open(os.path.join(folder, "monitor.json"), "w") as f:
        json.dump({"servers": servers}, f)
    credential = subprocess.run([args.binary, "monitor", "web-credential", "--dir", folder], capture_output=True, text=True, check=True).stdout.strip()
    panel = subprocess.Popen([args.binary, "monitor", "web", "--listen", f"127.0.0.1:{args.port}", "--dir", folder],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(50):
            try:
                request(args.port, "GET", "/login")
                break
            except OSError:
                time.sleep(0.1)
        idle = usage_of(panel.pid)
        status, cookie, _, _ = request(args.port, "POST", "/api/web/login", body={"credential": credential})
        assert status == 200, status
        admin = cookie.split(";")[0]
        links = []
        for s in servers:
            status, _, _, body = request(args.port, "POST", "/api/web/shares", admin, {"server": s["name"], "label": "client " + s["name"]})
            assert status == 200, body
            links.append(json.loads(body)["path"])

        stop = time.time() + args.secs
        counts = {"requests": 0, "errors": 0, "slowest": 0.0}
        lock = threading.Lock()

        def timed(*a):
            t = time.time()
            status, *_rest = request(*a)
            with lock:
                counts["requests"] += 1
                counts["slowest"] = max(counts["slowest"], time.time() - t)
                if status >= 400:
                    counts["errors"] += 1
            return status, _rest

        def administrator():
            while time.time() < stop:
                timed(args.port, "GET", "/api/state?lang=en", admin)
                time.sleep(5)

        def viewer(n):
            time.sleep(random.random() * 5)
            status, cookie, _, _ = request(args.port, "GET", links[n % len(links)])
            if status != 303:
                with lock:
                    counts["errors"] += 1
                return
            mine = cookie.split(";")[0]
            with_log = random.random() < args.logs
            job = f"job-{random.randrange(max(args.jobs, 1)):04d}"
            next_state = 0.0
            while time.time() < stop:
                if time.time() >= next_state:
                    timed(args.port, "GET", "/view/api/state", mine)
                    next_state = time.time() + 15
                if with_log and args.jobs:
                    timed(args.port, "GET", f"/view/api/log/{job}", mine)
                time.sleep(5)

        threads = [threading.Thread(target=administrator, daemon=True)]
        threads += [threading.Thread(target=viewer, args=(n,), daemon=True) for n in range(args.viewers)]
        cpu0 = usage_of(panel.pid)[2]
        t0 = time.time()
        for t in threads:
            t.start()
        print(f"panel idle: {idle[0] / 1024:.1f} MiB resident, {idle[3]} threads")
        print(f"{args.servers} servers x {args.jobs} jobs, {args.viewers} viewers ({args.logs:.0%} with a log open), {args.secs} s")
        while time.time() < stop:
            time.sleep(10)
            rss, hwm, cpu, threads_now = usage_of(panel.pid)
            print(f"  {time.time() - t0:5.0f} s  resident {rss / 1024:6.1f} MiB  peak {hwm / 1024:6.1f} MiB  cpu {100 * (cpu - cpu0) / (time.time() - t0):5.1f}% of one core  threads {threads_now}")
        for t in threads:
            t.join(timeout=35)
        rss, hwm, cpu, _ = usage_of(panel.pid)
        elapsed = time.time() - t0
        print(f"end: resident {rss / 1024:.1f} MiB, peak {hwm / 1024:.1f} MiB, cpu {100 * (cpu - cpu0) / elapsed:.1f}% of one core on average, "
              f"{counts['requests']} requests ({counts['requests'] / elapsed:.1f}/s), {counts['errors']} errors, slowest {counts['slowest'] * 1000:.0f} ms")
        return 1 if counts["errors"] else 0
    finally:
        panel.terminate()
        panel.wait(timeout=10)
        shutil.rmtree(folder, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
