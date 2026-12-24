"""Opens a Windows server's desktop through its API as a browser does, keeps it
moving for some seconds, and says what it took (`own_use` in /health, 0.4.2).

    python screen.py http://127.0.0.1:8787 TOKEN [SECONDS]

No package, and nothing is clicked or typed: it only asks for the picture, ten
times a second, all of it once a second, which is a screen that changes a lot.
"""

import base64
import json
import os
import socket
import struct
import sys
import time
import urllib.request
from urllib.parse import urlsplit

WIDTH_HEIGHT = 4
# What noVNC asks for: Tight, ZRLE, CopyRect, raw, its quality and compression,
# and the notices of a new size and of a last rectangle.
ENCODINGS = [7, 16, 1, 0, -26, -254, -223, -224]


def health(url, token):
    request = urllib.request.Request(f"{url}/health", headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(request, timeout=20) as answer:
        return json.load(answer)


def frame(payload):
    """A browser's frame: binary, masked."""
    size = len(payload)
    head = bytes([0x82, 0x80 | size]) if size < 126 else bytes([0x82, 0xFE]) + struct.pack(">H", size)
    mask = os.urandom(4)
    return head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload))


class Screen:
    def __init__(self, url, token):
        at = urlsplit(url)
        self.socket = socket.create_connection((at.hostname, at.port), timeout=20)
        key = base64.b64encode(os.urandom(16)).decode()
        self.socket.sendall((
            f"GET /v1/desktop/websockify HTTP/1.1\r\nHost: {at.netloc}\r\nAuthorization: Bearer {token}\r\n"
            f"Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n"
        ).encode())
        self.held = b""
        while b"\r\n\r\n" not in self.held:
            self.held += self.more()
        head, self.held = self.held.split(b"\r\n\r\n", 1)
        if b" 101 " not in head.split(b"\r\n")[0]:
            raise SystemExit(f"the desktop did not open: {head.decode(errors='replace')} {self.held[:300]!r}")
        self.message()  # its version
        self.send(b"RFB 003.008\n")
        self.message()  # no password
        self.send(b"\x01")
        self.message()  # accepted
        self.send(b"\x01")
        init = self.message()
        self.size = struct.unpack(">HH", init[:WIDTH_HEIGHT])
        self.send(struct.pack(">BxH", 2, len(ENCODINGS)) + b"".join(struct.pack(">i", e) for e in ENCODINGS))

    def more(self):
        got = self.socket.recv(65536)
        if not got:
            raise SystemExit("the desktop closed by itself")
        return got

    def message(self):
        while True:
            if len(self.held) >= 2:
                size, start = self.held[1] & 127, 2
                if size == 126 and len(self.held) >= 4:
                    size, start = struct.unpack(">H", self.held[2:4])[0], 4
                if size < 126 or start == 4:
                    if len(self.held) >= start + size:
                        payload, self.held = self.held[start:start + size], self.held[start + size:]
                        return payload
            self.held += self.more()

    def send(self, payload):
        self.socket.sendall(frame(payload))

    def watch(self, seconds):
        """Asks for the picture and drops it: the bytes that came."""
        came, asked, end = 0, 0, time.monotonic() + seconds
        self.socket.settimeout(0.1)
        while time.monotonic() < end:
            self.send(struct.pack(">BBHHHH", 3, 0 if asked % 10 == 0 else 1, 0, 0, *self.size))
            asked += 1
            until = time.monotonic() + 0.1
            while time.monotonic() < until:
                try:
                    came += len(self.more())
                except TimeoutError:
                    break
        return came


def told(use):
    return f"{use['memory_bytes'] / 2**20:.1f} MiB, {use['cpu_cores']:.3f} CPU" if use else "nothing"


def main():
    url, token = sys.argv[1].rstrip("/"), sys.argv[2]
    seconds = int(sys.argv[3]) if len(sys.argv) > 3 else 25
    # Two readings, 30 s apart, before the first figures.
    for _ in range(50):
        own = health(url, token).get("own_use")
        if own:
            break
        time.sleep(1)
    assert own, "no own_use in /health after 50 s"
    print(f"closed: this service {told(own['service'])}; TightVNC {told(own['remote'])}")
    assert 0 < own["service"]["memory_bytes"] < 200 << 20, own
    assert own["remote"] and own["remote"]["memory_bytes"] > 0, f"TightVNC was not found: {own}"
    screen = Screen(url, token)
    came = screen.watch(seconds)
    screen.socket.close()
    for _ in range(20):
        answer = health(url, token)
        last = answer["own_use"]["last_screen"]
        if last and not answer["own_use"]["screens_open"]:
            break
        time.sleep(0.5)
    assert last, f"the screen was not measured: {answer['own_use']}"
    print(f"open ({screen.size[0]}x{screen.size[1]}, changing all the time): both {told(last)}, "
          f"at most {last['cpu_cores_peak']:.3f} CPU, {last['sent_bytes'] / max(1, last['secs']) / 1024:.0f} KiB/s for {last['secs']} s")
    assert came > 0 and last["sent_bytes"] > 0 and last["memory_bytes"] > 0, last
    machine = answer["machine"]
    print(f"machine: {machine['cpu_busy_cores']} of {machine['cpus']} CPUs busy, "
          f"{machine['network_bytes_per_sec']} bytes/s, at most {machine['max_job_cpus']} CPU and "
          f"{machine['max_job_memory_bytes'] / 2**30:.2f} GiB per script, {machine['min_free_memory_bytes'] / 2**30:.2f} GiB kept free")
    assert machine["cpu_busy_cores"] is not None and machine["network_bytes_per_sec"] is not None, machine


if __name__ == "__main__":
    main()
