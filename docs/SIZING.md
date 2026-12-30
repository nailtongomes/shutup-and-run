# Sizing

How much RAM and CPU shutup-and-run uses: its own process, not the jobs. How much to leave to it is in [What to reserve](#what-to-reserve).

## The service

Measured by `tests/server/ram.py`, in CI on every commit on Linux and Windows since 0.4.13, on a server (`resource_profile = "server"`) over HTTPS. It is the system's own peak of the process (`VmHWM`; the peak working set on Windows), a new process for each case. **Any case above 100 MiB fails the build.**

| Case | Linux | Windows | 0.4.12, Linux | 0.4.12, Windows |
| --- | --- | --- | --- | --- |
| Every day: 4 slots, short jobs one after another, a panel reading | 17 MiB | 21 MiB | 17 MiB | 19 MiB |
| 16 slots printing without a stop, 16 logs open | 24 MiB | 28 MiB | 26 MiB | **54 MiB** |
| 4 jobs printing 50 MiB each | 20 MiB | 21 MiB | 20 MiB | 28 MiB |
| 100 downloads of a whole log at once | 22 MiB | 23 MiB | 21 MiB | 24 MiB |
| 5,000 jobs in the history, 10 lists of 2,000 at once | 19 MiB | 23 MiB | **78 MiB** | **57 MiB**, with logs of one line |
| 1,000 connections open at once | 30 MiB | 27 MiB | 30 MiB | 27 MiB |

- An idle service holds about 15 MiB, and more slots alone do not change it: 64 jobs that only waited added 0.2 MiB when `scripts/size.sh` counted them, before the beta. What moves it is what is asked of it at the same time.
- The history was the peak until 0.4.12: a list read each job's log to throw it away. In the test each of the 5,000 rows has a log of some 8 KiB, as a common robot's.
- The memory goes down again after each peak, not always to where it was: the allocator keeps some.
- **To see yours:** `GET /health` has `own_use.service` with `memory_bytes` and `memory_peak_bytes` (since the service started), and the panel's **Capacity** shows both.

CPU is close to nothing while idle: a reaper every 2 seconds and a poll every 30 are below what the kernel counts.

## Docker, per running slot

Measured by hand with `scripts/size.sh` before the beta, on this machine:

| | |
| --- | --- |
| OS | Linux 6.12.113+, x86_64, KVM |
| CPU | 4 vCPU, Intel Xeon (family 6, model 207), 1 thread per core |
| RAM | 16,387,328 KiB (`MemTotal`, about 15.6 GiB) |
| Docker | 29.1.3, cgroupfs, overlayfs. This daemon was started with iptables off, because the machine has no systemd. |
| Binary | release, `x86_64-unknown-linux-musl`, static-pie, stripped. rustc 1.99.1. |

RSS is `VmRSS`. Jobs were `busybox:1.36` running `sleep`, with `memory` set to `32m`.

`containerd-shim` RSS, and the growth of `dockerd` plus `containerd` over the idle baseline of 169,396 KiB. The container column is the job's own cgroup usage (`docker stats`), which for `sleep` is not the launcher and not the shim.

| Slots | Shim total | Shim each | Daemon above idle | Container RSS avg |
| --- | --- | --- | --- | --- |
| 1 | 10.7 MiB | 10.7 MiB | 11.0 MiB | 0.4 MiB |
| 8 | 85.4 MiB | 10.7 MiB | 11.9 MiB | 0.4 MiB |
| 32 | 344 MiB | 10.7 MiB | 23.3 MiB | 0.4 MiB |
| 64 | 688 MiB | 10.7 MiB | 39.3 MiB | 0.4 MiB |

The shim is about 11 MiB for every slot. The daemon's extra cost is about 0.6 MiB per slot once it is already running several. The first slot moved the daemon by 11 MiB, which did not keep growing at that rate.

## What to reserve

Leave **100 MiB of RAM and 0.25 CPU** to the service, on Linux and on Windows. That is well above every peak in the table, which are bursts a person's use does not reach.

On Linux, Docker is the larger part: about **165 MiB** for `dockerd` and `containerd` at rest, and about **12 MiB** for each running slot (one shim, plus a share of the daemon) before the container uses any of its `memory`. So, beside the system itself:

| Server | Service | Docker | Leave in all |
| --- | --- | --- | --- |
| Linux, 4 slots | 100 MiB | 215 MiB | about 320 MiB |
| Linux, 16 slots | 100 MiB | 360 MiB | about 460 MiB |
| Windows (scripts, no Docker), any slots | 100 MiB | none | 100 MiB |

`min_free_memory` already covers it by default: 1 GiB on a Linux server of up to 8 GiB, 512 MiB or more on a Windows one. TightVNC, when the desktop is on, is apart: `own_use.remote` says what it takes. The jobs come on top, each up to its `memory`.

## The relay

The relay of internet sharing (`shutup-and-run relay`) is small next to the traffic it carries. With `tests/internet/relay-load.py` (0.2.42, one 4-core machine, simulated PCs at a 50 to 120 ms round trip), a burst of 500 streams on four PCs took 27 MiB and 0.1 s of CPU, and one of 2000 took 45 MiB and 0.6 s: about 20 KB a stream. The table, and what limits first (140 streams per PC, the 10 s a stream waits for a place, the homes' upload), are in [INTERNET.md, "How many at once"](INTERNET.md#how-many-at-once).

**With TLS** (0.2.46, `relay-load.py --tls` against `--plain`, the same machine and burst, simulated PCs at a 50 ms round trip, 64 idle connections each, all of them TLS too):

| Burst | Relay memory, plain → TLS | Relay CPU, plain → TLS | Opened, median (95%), plain → TLS |
| --- | --- | --- | --- |
| 500 streams on 4 PCs | 20 → 33 MiB | 0.20 → 0.61 s | 0.38 s (1.11) → 0.86 s (1.33) |
| 2000 streams on 15 PCs | 68 → 110 MiB | 0.80 → 2.47 s | 1.02 s (1.61) → 4.83 s (5.38) |

The relay's CPU is every handshake of the burst (2000 containers and 960 idle PC connections) and the bytes encrypted twice: about half a millisecond a handshake. The longer opening times are mostly the load generator's: one Python process makes all 2000 handshakes in turn on the same machine, where in use each container makes its own. Memory grows about 40% (some 15 KB more a connection). 512 MiB still covers several thousand streams; the homes' upload stays the limit. The certificate is ECDSA (`certbot.sh`), whose handshake costs a fraction of an RSA one when hundreds of PCs reconnect after a restart.

Reserve **512 MiB** (`examples/relay/compose.yml`): the kernel's socket buffers count in a container's memory, and under real traffic they are larger than in the test. Give it **65536 open files** (two per stream): with 1024 a burst of 900 spent 16 s of CPU on failed `accept`s. The machine's bandwidth is what to watch: with the containers on the relay's own server, each byte crosses its link once.

## The web panel

The monitor as a web panel (`monitor web`, 0.2.56, [MONITOR-WEB.md](MONITOR-WEB.md)) reads every server once every 15 seconds, whoever is looking. Clients add only their own requests to the panel: a client's page asks the panel for its state every 15 seconds, and for a job's log every 5 seconds while the log is open. A job's log is asked of its server at most once every 5 seconds, however many clients look at it.

Measured with `tests/monitor/web-load.py` (0.2.56, the release binary, a 4-core machine). Each run lasted 90 seconds, with one administrator on the whole page (refreshed every 5 seconds) and half of the clients with a log of 200 lines open:

| Servers × running jobs each | Clients | Requests to the panel | Memory, end (peak) | CPU, average |
| --- | --- | --- | --- | --- |
| idle, no visitor | 0 | – | 11 to 15 MiB | ~0 |
| 5 × 10 | 10 | 2 a second | 14 MiB (15) | 0.2% of one core |
| 20 × 20 | 50 | 9 a second | 22 MiB (24) | 1.1% |
| 32 × 30 | 200 | 35 a second | 25 MiB (30) | 3.9% |
| 32 × 30 | 500 | 80 a second | 33 MiB (38) | 7.8% |

The slowest answer was 19 ms, and no request failed.

These stand-in servers answer plain HTTP on the same machine. Real servers reached through the relay add a TLS handshake per request: with 32 servers, about 9 handshakes a second at roughly half a millisecond each, which is well under 1% of a core more. That cost is on the relay too.

32 is the monitor's limit of servers. Reserve **256 MiB and one CPU** (`examples/monitor/compose.yml`). That is several times the peak above, and leaves room for a large snapshot restore (up to 24 MiB) and for the access log, which is read whole when `/web` opens. A kvm8 with the relay, Caddy and cloudflared on it has room for this many times over. What grows with clients is the number of requests and the bandwidth: a client with a log open receives about 20 KB every 5 seconds.

### Far above the use it is for (0.4.4)

The same tool on the release binary of 0.4.4, 32 servers × 30 running jobs each, half of the clients with a log open, to see where it gives in. Local test: panel, stand-in servers and the clients' simulator share one 4-core machine, and the panel had no CPU limit.

| Clients | Run | Requests to the panel | Memory, end (peak) | CPU, average | Slowest answer | Errors |
| --- | --- | --- | --- | --- | --- | --- |
| 200 | 40 s | 32 a second | 18.5 MiB (23.5) | 5.1% of one core | 26 ms | 0 |
| 1,000 | 40 s | 153 a second | 27.1 MiB (32.0) | 22.6% | 60 ms | 0 |
| 3,000 | 35 s | 473 a second | 38.1 MiB (45.4) | 87.6% | 258 ms | 0 |
| 6,000 | 35 s | 766 a second | 44.2 MiB (108.6) | 123.7% | 4.8 s | 0 |

A client is an open page, not a request in flight: it asks every 15 seconds, and every 5 with a log open. At 3,000 the panel uses nearly the one CPU of the compose file. At 6,000 it needs more than that, answers late, and still answers all. The 4.8 seconds include the simulator's own wait for the same cores, so they say that it is past the knee, not how slow it would be on a machine of its own. No network, TLS or proxy is in these figures.

With 32 servers whose jobs had names of 400 characters, right-to-left text, HTML and scripts in their names and logs, the pages ran none of it and kept their width at 1440 and 390 pixels. A name that long does push the other columns of a list out of sight.

### Screens through the panel (0.2.57)

A job's screen goes through the panel, from the server to the browser, and on a link that may only watch, the browser's half goes through the view-only filter (`src/viewonly.rs`). `tests/monitor/web-load.py --screens N --kbps K` opens N screens the way a browser does (ticket, screens' name, cookie, WebSocket), each fed K KB/s by its stand-in server and asking for a picture, with a mouse move the filter drops, every second. Every screen was a watch-only one, the filter's worst case. Measured for 60 seconds each (0.2.57, the release binary, a 4-core machine), with the administrator and the clients of the table above still at work:

| Servers × running jobs | Clients | Screens open × stream each | Through the panel | Memory, end (peak) | CPU, average |
| --- | --- | --- | --- | --- | --- |
| 5 × 20 | 20 | 5 × 200 KB/s | 0.9 MB/s | 16 MiB (16) | 0.9% of one core |
| 10 × 20 | 50 | 20 × 500 KB/s | 8.7 MB/s | 17 MiB (19) | 2.4% |
| 32 × 20 | 200 | 50 × 500 KB/s | 22 MB/s | 26 MiB (32) | 6.7% |

The slowest answer was 16 ms, and nothing failed. The stand-ins sent a little under their nominal rate. A noVNC screen of a browser automation is about 50 to 500 KB/s while the page changes, and close to nothing while it waits. With real servers over TLS, the panel decrypts what it receives (AES with the CPU's instructions): at 22 MB/s that is about 1 to 2% of a core more, and the relay pays the same.

What grows is bandwidth, not CPU or memory: every screen crosses the machine twice, in from the server and out to the browser (twice again for the relay when the server comes through it on the same machine). 50 screens at 500 KB/s are about 180 Mbit/s each way. The 256 MiB and one CPU of the compose file are enough for that, and the kvm8's link is the thing to watch.
