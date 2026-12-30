"""The most memory the service takes, case by case (0.4.13): what a person
leaves to it on a small machine. Fails when a case passes LIMIT.

    python3 tests/server/ram.py target/release/shutup-and-run

On Linux it needs Docker, and pulls python:3-alpine; on Windows its scripts
run with this Python. Its server is its own, on 127.0.0.1, with a folder of
its own that is deleted at the end. The figure is the system's own peak of
that process (VmHWM; the peak working set on Windows), one process a case.
"""

import concurrent.futures as cf
import contextlib
import http.client
import http.server
import json
import os
import shutil
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import threading
import time

LIMIT = 100  # MiB
WINDOWS = os.name == "nt"
IMAGE = "python:3-alpine"
TOKEN = "t" * 40
HEADERS = {"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"}
SCRIPTS = {
    "short": 'print("ola " * 200)',
    "talks": 'import time\nfor i in range(40):\n    print("linha " * 4000, flush=True)\n    time.sleep(.3)',
    "floods": 'for i in range(51200):\n    print("x" * 1023)',
    "whole": 'for i in range(3000):\n    print("y" * 200)',
}

if WINDOWS:
    import ctypes

    class Counters(ctypes.Structure):
        _fields_ = [("size", ctypes.c_uint32), ("faults", ctypes.c_uint32)] + [
            (name, ctypes.c_size_t)
            for name in ("peak", "now", "a", "b", "c", "d", "e", "f")
        ]

    KERNEL = ctypes.WinDLL("kernel32")
    KERNEL.OpenProcess.restype = ctypes.c_void_p
    KERNEL.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_uint32]
    KERNEL.K32GetProcessMemoryInfo.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32]
    KERNEL.CloseHandle.argtypes = [ctypes.c_void_p]


def memory(pid):
    """(now, peak) of a process, in MiB."""
    if WINDOWS:
        handle = KERNEL.OpenProcess(0x1000, 0, pid)
        counters = Counters()
        counters.size = ctypes.sizeof(counters)
        read = KERNEL.K32GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.size)
        KERNEL.CloseHandle(handle)
        assert read, "the process's memory was not read"
        return counters.now / 2**20, counters.peak / 2**20
    with open(f"/proc/{pid}/status", encoding="utf-8") as status:
        said = dict(line.split(":", 1) for line in status)
    return tuple(int(said[key].split()[0]) / 1024 for key in ("VmRSS", "VmHWM"))


class Scripts(http.server.BaseHTTPRequestHandler):
    """A Windows server's jobs are scripts, by address."""

    def do_GET(self):
        body = SCRIPTS[self.path.strip("/").removesuffix(".py")].encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


class Bench:
    def __init__(self, binary, folder):
        self.binary, self.folder, self.failed = os.path.abspath(binary), folder, []
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            self.port = free.getsockname()[1]
        self.tls = ssl._create_unverified_context()
        openssl = shutil.which("openssl")
        assert openssl, "openssl is needed, for the server's certificate"
        self.cert, self.key = (os.path.join(folder, name) for name in ("tls.crt", "tls.key"))
        subprocess.run(
            [openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost",
             "-addext", "subjectAltName=IP:127.0.0.1", "-keyout", self.key, "-out", self.cert],
            check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        self.scripts = ""
        if WINDOWS:
            served = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Scripts)
            threading.Thread(target=served.serve_forever, daemon=True).start()
            self.scripts = f"http://127.0.0.1:{served.server_address[1]}/"
        else:
            subprocess.run(["docker", "pull", "-q", IMAGE], check=True, stdout=subprocess.DEVNULL)

    def config(self, slots):
        config = {
            "listen": f"127.0.0.1:{self.port}", "token": TOKEN, "max_slots": slots, "resource_profile": "server",
            "allowlist": [self.scripts or "python"], "min_free_disk": "0", "min_free_memory": "0",
            "max_job_memory": "128m", "history_path": os.path.join(self.folder, "jobs.sqlite").replace("\\", "/"),
            "tls_cert": self.cert, "tls_key": self.key, "pull_policy": "missing",
        }
        if WINDOWS:
            config |= {"python": sys.executable, "max_starting": 0}
        path = os.path.join(self.folder, "config.json")
        with open(path, "w", encoding="utf-8") as file:
            json.dump(config, file)
        os.chmod(path, 0o600)
        return path

    @contextlib.contextmanager
    def case(self, name, slots=4):
        """One process of the service, and its peak once the block ends."""
        with open(os.path.join(self.folder, "log"), "a", encoding="utf-8") as log:
            process = subprocess.Popen(
                [self.binary, "serve"], env={**os.environ, "SHUTUP_AND_RUN_CONFIG": self.config(slots)},
                stdin=subprocess.DEVNULL, stdout=log, stderr=log,
            )
            try:
                self.up(process)
                note = []
                yield note
                _, peak = memory(process.pid)
                time.sleep(1)
                now, _ = memory(process.pid)
                print(f"RAM {name:<48} peak {peak:6.1f} MiB, after {now:6.1f}  {' '.join(note)}", flush=True)
                if peak > LIMIT:
                    self.failed.append(name)
            finally:
                process.terminate()
                process.wait(30)

    def up(self, process):
        for _ in range(100):
            with contextlib.suppress(OSError):
                if self.ask("/health")[0] == 200:
                    return
            if process.poll() is not None:
                break
            time.sleep(0.2)
        with open(os.path.join(self.folder, "log"), encoding="utf-8", errors="replace") as log:
            raise SystemExit("the server did not start:\n" + log.read()[-1500:])

    def ask(self, path, method="GET", body=None):
        link = http.client.HTTPSConnection("127.0.0.1", self.port, timeout=60, context=self.tls)
        try:
            link.request(method, path, None if body is None else json.dumps(body), HEADERS)
            answer = link.getresponse()
            return answer.status, answer.read()
        finally:
            link.close()

    def push(self, script):
        job = {"memory": "64m", "timeout_secs": 120}
        if WINDOWS:
            job["image"] = f"{self.scripts}{script}.py"
        else:
            job |= {"image": IMAGE, "command": ["python", "-c", SCRIPTS[script]]}
        status, answer = self.ask("/v1/jobs", "POST", job)
        return json.loads(answer).get("id") if status in (200, 202) else None

    def idle(self):
        end = time.time() + 90
        while json.loads(self.ask("/v1/jobs?state=running")[1])["jobs"]:
            assert time.time() < end, "the jobs did not end"
            time.sleep(0.3)

    def panel(self):
        for path in ("/health", "/v1/jobs?state=running", "/v1/jobs?state=ended&limit=100", "/metrics", "/v1/diagnostics"):
            self.ask(path)


def at_once(call, count):
    with cf.ThreadPoolExecutor(count) as pool:
        return list(pool.map(lambda _: call(), range(count)))


def fill_history(path, rows=5000, log="linha de um log comum, com a hora e o que foi feito\n" * 160):
    """Copies of the last job that ended, each with the log of a usual one."""
    base = sqlite3.connect(path)
    names = [column[1] for column in base.execute("pragma table_info(jobs)")]
    one = dict(zip(names, base.execute("select * from jobs where ended_at is not null limit 1").fetchone()))
    line = f"insert into jobs({','.join(names)}) values({','.join('?' * len(names))})"
    base.executemany(line, ([({**one, "id": f"{n:032x}", "job_key": f"k{n}", "logs": log})[name] for name in names] for n in range(rows)))
    base.commit()
    base.close()


def run(bench):
    with bench.case("every day: 4 slots, short jobs, a panel") as note:
        end, done = time.time() + 15, []

        def push_on():
            while time.time() < end:
                if job := bench.push("short"):
                    done.append(job)
                else:
                    time.sleep(0.2)

        pushing = [threading.Thread(target=push_on) for _ in range(4)]
        for thread in pushing:
            thread.start()
        while time.time() < end:
            bench.panel()
            time.sleep(1)
        for thread in pushing:
            thread.join()
        bench.idle()
        note.append(f"{len(done)} jobs")
        assert done

    with bench.case("16 slots printing, 16 logs open", 16) as note:
        jobs = [job for job in at_once(lambda: bench.push("talks"), 16) if job]
        assert len(jobs) == 16, f"{len(jobs)} of 16 started"
        end = time.time() + 12
        with cf.ThreadPoolExecutor(16) as pool:
            while time.time() < end:
                list(pool.map(lambda job: bench.ask(f"/v1/jobs/{job}?logs=true"), jobs))
                bench.panel()
                time.sleep(0.5)
        bench.idle()

    with bench.case("4 jobs printing 50 MiB each") as note:
        assert all(at_once(lambda: bench.push("floods"), 4))
        bench.idle()

    with bench.case("100 downloads of a whole log at once") as note:
        job = bench.push("whole")
        bench.idle()
        time.sleep(1)
        got = at_once(lambda: bench.ask(f"/v1/jobs/{job}?logs=all"), 100)
        assert all(status == 200 for status, _ in got)
        note.append(f"{len(got[0][1]) // 1024} KiB each")

    fill_history(os.path.join(bench.folder, "jobs.sqlite"))
    with bench.case("5,000 in the history, 10 lists of 2,000 at once") as note:
        got = at_once(lambda: bench.ask("/v1/jobs?state=ended&limit=2000"), 10)
        assert all(status == 200 and len(json.loads(body)["jobs"]) == 2000 for status, body in got)
        note.append(f"{len(got[0][1]) // 1024} KiB each")

    with bench.case("1,000 connections open at once") as note:
        held = [bench.tls.wrap_socket(socket.create_connection(("127.0.0.1", bench.port), 10)) for _ in range(1000)]
        note.append(f"{len(held)} held")
        for link in held:
            link.close()


def main():
    folder = tempfile.mkdtemp(prefix="sar-ram-")
    try:
        bench = Bench(sys.argv[1], folder)
        run(bench)
    finally:
        shutil.rmtree(folder, ignore_errors=True)
    if bench.failed:
        raise SystemExit(f"over {LIMIT} MiB: {'; '.join(bench.failed)}")
    print(f"PASS: no case passed {LIMIT} MiB")


if __name__ == "__main__":
    main()
