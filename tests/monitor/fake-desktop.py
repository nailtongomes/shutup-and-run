#!/usr/bin/env python3
"""A made-up Windows server with a desktop (0.3.12), for desktop.cjs: the
answers of a server of scripts/monitor-scene.py, a VNC server behind
/v1/desktop/websockify with no password, 400x300, that keeps what it is sent,
and a folder of results with one file (0.4.6).

    fake-desktop.py PORT SCENE_PORT TOKEN

GET /sent (no token) lists the keys, clicks and clipboard texts received; GET
/say/WORD makes /health say that of the desktop."""
import base64
import hashlib
import http.server
import json
import struct
import sys
import urllib.parse
import urllib.request

PORT, SCENE, TOKEN = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
WIDTH, HEIGHT = 400, 300
SENT = []
# What the service and TightVNC take, closed and the last time open (0.4.2).
OWN_USE = {"service": {"memory_bytes": 12 << 20, "cpu_cores": 0.01}, "remote": {"memory_bytes": 9 << 20, "cpu_cores": 0.0},
           "screens_open": 0, "last_screen": {"ended_at": 1, "secs": 100, "memory_bytes": 40 << 20, "cpu_cores": 0.31,
                                              "cpu_cores_peak": 0.62, "sent_bytes": 100 * (80 << 10)}}
STATE = ["ready"]
REPORT, CONTENT = "acme/relatório março.csv", b"a;b\n1;2\n"
OPEN = urllib.request.build_opener(urllib.request.ProxyHandler({})).open


class Desktop:
    """RFB 3.8 over a browser's WebSocket."""

    def __init__(self, rfile, wfile):
        self.rfile, self.wfile, self.buffer = rfile, wfile, b""

    def send(self, data):
        n = len(data)
        size = bytes([n]) if n < 126 else b"\x7e" + struct.pack(">H", n) if n < 65536 else b"\x7f" + struct.pack(">Q", n)
        self.wfile.write(b"\x82" + size + data)
        self.wfile.flush()

    def exact(self, n):
        out = self.rfile.read(n)
        if len(out) < n:
            raise EOFError
        return out

    def read(self, n):
        while len(self.buffer) < n:
            head = self.exact(2)
            size = head[1] & 0x7F
            if size == 126:
                size = struct.unpack(">H", self.exact(2))[0]
            elif size == 127:
                size = struct.unpack(">Q", self.exact(8))[0]
            key = self.exact(4)
            data = bytes(b ^ key[i % 4] for i, b in enumerate(self.exact(size)))
            if head[0] & 15 == 8:
                raise EOFError
            if head[0] & 15 < 3:
                self.buffer += data
        out, self.buffer = self.buffer[:n], self.buffer[n:]
        return out

    def run(self):
        self.send(b"RFB 003.008\n")
        assert self.read(12) == b"RFB 003.008\n"
        self.send(b"\x01\x01")
        assert self.read(1) == b"\x01"
        self.send(b"\0\0\0\0")
        self.read(1)
        name = b"made up"
        pixel = struct.pack(">BBBBHHHBBBxxx", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
        self.send(struct.pack(">HH", WIDTH, HEIGHT) + pixel + struct.pack(">I", len(name)) + name)
        shift, drawn = (16, 8, 0), False
        while True:
            kind = self.read(1)[0]
            if kind == 0:
                form = struct.unpack(">3x4B3H3B3x", self.read(19))
                shift = form[-3:]
            elif kind == 2:
                self.read(4 * struct.unpack(">xH", self.read(3))[0])
            elif kind == 3:
                self.read(9)
                if not drawn:
                    drawn = True
                    # One colour, rgb(30, 120, 200).
                    color = sum(c << s for c, s in zip((30, 120, 200), shift))
                    self.send(struct.pack(">BxHHHHHi", 0, 1, 0, 0, WIDTH, HEIGHT, 0)
                              + struct.pack("<I", color) * (WIDTH * HEIGHT))
            elif kind == 4:
                down, key = struct.unpack(">Bxxi", self.read(7))
                SENT.append(["key", down, key])
            elif kind == 5:
                buttons, x, y = struct.unpack(">BHH", self.read(5))
                SENT.append(["pointer", buttons, x, y])
            elif kind == 6:
                SENT.append(["text", self.read(struct.unpack(">3xI", self.read(7))[0]).decode("latin-1")])
            else:
                raise AssertionError(f"message {kind}")


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, data):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/sent":
            return self.answer(json.dumps(SENT).encode())
        if self.path.startswith("/say/"):
            STATE[0] = self.path[5:]
            return self.answer(b"{}")
        if self.headers.get("Authorization") != f"Bearer {TOKEN}":
            return self.send_error(401)
        if self.path == "/v1/outputs":
            return self.answer(json.dumps({"folder": "C:/robos/saida", "skipped": 0, "truncated": False,
                                           "files": [{"name": REPORT, "bytes": len(CONTENT), "modified_at": 1798000000}]}).encode())
        if self.path == "/v1/outputs/file?" + urllib.parse.urlencode({"name": REPORT}):
            return self.answer(CONTENT)
        if self.path == "/v1/desktop":
            return self.answer(b'{"desktop":"ready"}')
        if self.path == "/v1/desktop/websockify":
            key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                             b"Sec-WebSocket-Accept: " + base64.b64encode(hashlib.sha1(key.encode()).digest()) + b"\r\n\r\n")
            self.close_connection = True
            try:
                Desktop(self.rfile, self.wfile).run()
            except (EOFError, OSError):
                pass
            return None
        ask = urllib.request.Request(f"http://127.0.0.1:{SCENE}{self.path}", headers={"Authorization": f"Bearer {TOKEN}"})
        try:
            with OPEN(ask, timeout=5) as r:
                kind, data = r.headers["Content-Type"], r.read()
        except urllib.error.HTTPError as e:
            return self.send_error(e.code)
        if self.path == "/health":
            data = json.dumps({**json.loads(data), "desktop": True, "desktop_state": STATE[0], "local_outputs": True,
                               "own_use": OWN_USE}).encode()
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        return self.wfile.write(data)


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
