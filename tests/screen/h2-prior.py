"""HTTP/2 by prior knowledge against the worker's TLS port, for linux.sh.

The worker serves upgrades (a job's screen is a WebSocket), so axum-server
runs in its auto mode, which speaks HTTP/2 to a client that starts with the
preface even though TLS offers only http/1.1. There it allows no stream, so
no request is dispatched, and the first request's deadline (10 s) closes the
connection: an idle HTTP/2 connection cannot hold a descriptor for ever.

    python3 -I tests/screen/h2-prior.py PORT

Prints `closed` when the worker closed it in time and answered nothing.
"""

import socket
import ssl
import sys
import time

tls = ssl.create_default_context()
tls.check_hostname = False
tls.verify_mode = ssl.CERT_NONE
conn = tls.wrap_socket(socket.create_connection(("127.0.0.1", int(sys.argv[1]))))
# The preface, an empty SETTINGS frame, then HEADERS on stream 1 with
# END_STREAM and END_HEADERS: GET https / from HPACK's static table.
conn.sendall(
    b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
    + bytes([0, 0, 0, 4, 0, 0, 0, 0, 0])
    + bytes([0, 0, 3, 1, 5, 0, 0, 0, 1, 0x82, 0x87, 0x84])
)
start, got = time.time(), b""
conn.settimeout(30)
try:
    while True:
        chunk = conn.recv(4096)
        if not chunk:
            break
        got += chunk
except OSError:
    pass
took = time.time() - start
# The frames' types: HEADERS (1) or DATA (0) would be an answer.
types, i = [], 0
while i + 9 <= len(got):
    length = int.from_bytes(got[i : i + 3], "big")
    types.append(got[i + 3])
    i += 9 + length
answered = 0 in types or 1 in types
print("closed" if took < 15 and not answered else f"open after {took:.0f}s, frames {types}")
