#!/usr/bin/env python3
"""A burst of containers through the relay, and a home whose internet falls.

A hand test, not CI (docs/INTERNET.md, "How many at once"). Simulated PCs
speak the PCs' protocol to a real relay with a round trip you choose; a
local site answers each request with 32 KiB; the containers are CONNECTs
through the relay's proxy. It prints how many streams opened, how long they
took, what the refused ones got, which PC carried them, and the relay's
memory, open files and CPU (when this script started it).

Its own relay, on loopback (the binary of this checkout):

  python3 tests/internet/relay-load.py --binary target/release/shutup-and-run \
      --pcs vm-1,vm-2,vm-3,phone --burst 500
  python3 tests/internet/relay-load.py --binary target/release/shutup-and-run --scenario fall

A relay already running, on the operator's server (its PCs' port and its
proxy as this machine reaches them, and its token in RELAY_TOKEN). The
simulated PCs connect as load-vm-1, load-vm-2... with a password made here;
they leave when the script ends, and the relay forgets them at its restart:

  RELAY_TOKEN=... python3 tests/internet/relay-load.py \
      --agents 127.0.0.1:7000 --proxy 172.17.0.1:8080 --burst 300

With --tls (0.2.46) its own relay has a throwaway self-signed certificate
(made with `openssl`), and the PCs and the containers speak TLS to it: run
it with and without to compare (docs/SIZING.md). With a relay already
running, --tls trusts the authorities this machine trusts, or --cafile.

Needs only Python 3.9+. Each stream takes a few open files here too:
`ulimit -n 65536` first for bursts over a few hundred.
"""
import argparse
import asyncio
import base64
import collections
import os
import secrets
import socket
import ssl
import subprocess
import tempfile
import sys
import time

HELLO = "SAR2"
# Tasks nothing else holds: Python would collect them mid-stream otherwise.
RUNNING = set()


def spawn(coro):
    task = asyncio.create_task(coro)
    RUNNING.add(task)
    task.add_done_callback(RUNNING.discard)
    return task


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class FakePC:
    """`idle` connections to the relay, each answering one claim; a claimed
    one is replaced at once, as `internet serve` does. `frozen` is a home
    whose internet fell: nothing more is read or sent, nothing is closed."""

    def __init__(self, pc_id, secret, args, carried):
        self.id, self.secret, self.args, self.carried = pc_id, secret, args, carried
        self.frozen = asyncio.Event()

    def start(self):
        for _ in range(self.args.idle):
            spawn(self.slot())

    async def slot(self):
        while not self.frozen.is_set():
            try:
                await self.link()
            except (OSError, asyncio.IncompleteReadError, ConnectionError):
                await asyncio.sleep(1)

    async def link(self):
        rtt = self.args.rtt
        host, port = self.args.agents.rsplit(":", 1)
        await asyncio.sleep(rtt / 2)
        r, w = await asyncio.open_connection(host, int(port), ssl=self.args.ssl)
        token = f" {self.args.token}" if self.args.token else ""
        w.write(f"{HELLO} {self.id} {self.secret}{token}\n".encode())
        await w.drain()
        await asyncio.sleep(rtt)
        line = await r.readline()
        if not line.startswith(b"OK"):
            sys.exit(f"the relay refused {self.id}: {line.decode().strip()}")
        while True:
            reading = asyncio.ensure_future(r.readline())
            frozen = asyncio.ensure_future(self.frozen.wait())
            done, _ = await asyncio.wait({reading, frozen}, timeout=10,
                                         return_when=asyncio.FIRST_COMPLETED)
            if frozen in done:
                reading.cancel()
                await asyncio.sleep(3600)  # open and silent
            frozen.cancel()
            if not done:
                reading.cancel()
                w.write(b"P\n")
                await w.drain()
                continue
            line = reading.result()
            if not line:
                return
            text = line.decode().strip()
            if text.startswith("C "):
                spawn(self.carry(r, w, text[2:]))
                return

    async def carry(self, r, w, target):
        rtt = self.args.rtt
        await asyncio.sleep(rtt / 2)
        w.write(b"A\n")
        await w.drain()
        host, port = target.rsplit(":", 1)
        try:
            sr, sw = await asyncio.open_connection(host, int(port))
        except OSError as e:
            w.write(f"NO {e}\n".encode())
            w.close()
            return
        await asyncio.sleep(rtt)  # the site's own handshake, from the home
        w.write(b"OK\n")
        await w.drain()
        self.carried[self.id] += 1
        await asyncio.gather(pipe(r, sw), pipe(sr, w))


async def pipe(r, w):
    try:
        while data := await r.read(65536):
            w.write(data)
            await w.drain()
    except (OSError, ConnectionError):
        pass
    finally:
        w.close()


async def site(reader, writer):
    body = b"x" * 32768
    try:
        while True:
            await reader.readuntil(b"\r\n\r\n")
            writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
            await writer.drain()
    except (OSError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
        pass
    finally:
        writer.close()


async def stream(args, login, secret, site_port, results):
    """One container's stream: CONNECT, one request, held `hold` seconds."""
    began = time.monotonic()
    host, port = args.proxy.rsplit(":", 1)
    try:
        r, w = await asyncio.open_connection(host, int(port), ssl=args.ssl)
        auth = base64.b64encode(f"{login}:{secret}".encode()).decode()
        w.write(f"CONNECT 127.0.0.1:{site_port} HTTP/1.1\r\n"
                f"Proxy-Authorization: Basic {auth}\r\n\r\n".encode())
        await w.drain()
        status = await asyncio.wait_for(r.readline(), 120)
        if b" 200 " not in status:
            rest = await asyncio.wait_for(r.read(500), 5)
            why = rest.decode(errors="replace").split("\r\n\r\n")[-1].strip()
            results[f"{status.decode().split(' ', 1)[-1].strip()}: {why[:90]}"] += 1
            w.close()
            return None
        await r.readline()
        opened = time.monotonic() - began
        w.write(b"GET / HTTP/1.1\r\nHost: site\r\n\r\n")
        await w.drain()
        await r.readuntil(b"\r\n\r\n")
        await r.readexactly(32768)
        await asyncio.sleep(args.hold)
        w.close()
        results["ok"] += 1
        return opened
    except (OSError, asyncio.TimeoutError, asyncio.IncompleteReadError, ssl.SSLError) as e:
        results[f"error: {type(e).__name__}"] += 1
        return None


def usage_of(pid):
    """Memory (MiB), open files and CPU seconds of the relay, on Linux."""
    try:
        with open(f"/proc/{pid}/status") as f:
            rss = next(int(l.split()[1]) // 1024 for l in f if l.startswith("VmRSS"))
        fds = len(os.listdir(f"/proc/{pid}/fd"))
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
        return rss, fds, cpu
    except (OSError, StopIteration, ValueError):
        return None


async def burst(args, login, secret, site_port, pid, label):
    results = collections.Counter()
    peak = [0, 0]

    async def watch():
        while pid:
            u = usage_of(pid)
            if u:
                peak[0], peak[1] = max(peak[0], u[0]), max(peak[1], u[1])
            await asyncio.sleep(0.2)

    watcher = asyncio.create_task(watch())
    began = time.monotonic()
    opened = await asyncio.gather(*[stream(args, login, secret, site_port, results)
                                    for _ in range(args.burst)])
    wall = time.monotonic() - began
    watcher.cancel()
    times = sorted(t for t in opened if t is not None)

    def q(p):
        return f"{times[min(len(times) - 1, int(p * len(times)))]:.2f}s" if times else "-"

    label = f"{label} ({'TLS' if args.ssl else 'plain'})"
    print(f"{label}: {args.burst} streams through {login}, {results['ok']} ok in {wall:.1f}s; "
          f"opened in {q(.5)} (median), {q(.95)} (95%), {q(1)} (slowest)")
    for why, n in sorted(results.items()):
        if why != "ok":
            print(f"  {n} x {why}")
    if pid:
        u = usage_of(pid)
        print(f"  relay: up to {peak[0]} MiB and {peak[1]} open files"
              + (f", {u[2]:.2f}s of CPU so far" if u else ""))


async def main():
    a = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    a.add_argument("--binary", help="start this relay on loopback")
    a.add_argument("--agents", help="the PCs' port of a relay already running")
    a.add_argument("--proxy", help="its proxy, as this machine reaches it")
    a.add_argument("--pcs", default="vm-1", help="simulated PCs, in a login's order")
    a.add_argument("--scenario", choices=["burst", "fall"], default="burst")
    a.add_argument("--burst", type=int, default=140, help="streams at once")
    a.add_argument("--hold", type=float, default=5, help="seconds each stream stays open")
    a.add_argument("--rtt", type=float, default=0.05, help="round trip to the PCs, seconds")
    a.add_argument("--idle", type=int, default=64, help="idle connections per PC")
    a.add_argument("--tls", action="store_true", help="the relay's two ports speak TLS")
    a.add_argument("--cafile", help="with --tls and a relay already running: its authority")
    args = a.parse_args()
    args.token = os.environ.get("RELAY_TOKEN") or ""
    args.ssl = None
    work = tempfile.mkdtemp()
    relay = None
    pid = 0
    prefix = ""
    if args.binary:
        args.agents = f"127.0.0.1:{free_port()}"
        args.proxy = f"127.0.0.1:{free_port()}"
        args.token = args.token or secrets.token_hex(12)
        env = dict(os.environ, SHUTUP_AND_RUN_RELAY_TOKEN=args.token,
                   SHUTUP_AND_RUN_RELAY_ADMIN_TOKEN=secrets.token_hex(12))
        secure = ["--plain"]
        if args.tls:
            cert, key = os.path.join(work, "cert.pem"), os.path.join(work, "key.pem")
            subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt",
                            "ec_paramgen_curve:prime256v1", "-nodes", "-days", "1",
                            "-subj", "/CN=relay-load", "-addext", "subjectAltName=IP:127.0.0.1",
                            "-keyout", key, "-out", cert], check=True, capture_output=True)
            secure = ["--tls-cert", cert, "--tls-key", key]
            args.ssl = ssl.create_default_context(cafile=cert)
        relay = subprocess.Popen([args.binary, "relay", *secure, "--agents", args.agents, "--proxy", args.proxy],
                                 env=env, stdout=subprocess.DEVNULL)
        pid = relay.pid
        await asyncio.sleep(0.5)
    elif not (args.agents and args.proxy):
        a.error("--binary, or --agents and --proxy of a relay already running")
    else:
        prefix = "load-"
        if args.tls:
            args.ssl = ssl.create_default_context(cafile=args.cafile)
    try:
        server = await asyncio.start_server(site, "127.0.0.1", 0, backlog=4096)
        site_port = server.sockets[0].getsockname()[1]
        secret = secrets.token_hex(16)
        carried = collections.Counter()
        names = [prefix + n for n in args.pcs.split(",")]
        if args.scenario == "fall" and len(names) < 2:
            names = [prefix + "vm-1", prefix + "vm-2"]
        pcs = [FakePC(n, secret, args, carried) for n in names]
        for pc in pcs:
            pc.start()
        await asyncio.sleep(2 + args.rtt * 4)
        login = "+".join(names)
        if args.scenario == "burst":
            await burst(args, login, secret, site_port, pid, "burst")
        else:
            args.burst, args.hold = min(args.burst, 20), 0
            pcs[0].frozen.set()
            fell = time.monotonic()
            print(f"{names[0]}'s internet fell: its connections stay open and silent")
            for after in (1, 10, 20, 40):
                await asyncio.sleep(max(0.0, fell + after - time.monotonic()))
                await burst(args, login, secret, site_port, pid, f"{after}s after the fall")
        print("  carried by:", dict(carried))
    finally:
        if relay:
            relay.terminate()
        others = [t for t in asyncio.all_tasks() if t is not asyncio.current_task()]
        for t in others:
            t.cancel()
        await asyncio.gather(*others, return_exceptions=True)


if __name__ == "__main__":
    asyncio.run(main())
