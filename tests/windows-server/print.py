"""What an agent asks a Windows server for, through the web panel: a screenshot
of its desktop (0.4.5), a file its scripts left, and a pause (0.4.6).

    python print.py EXE http://127.0.0.1:8787 TOKEN PNG OUTPUTS

EXE runs the panel, on this machine and in a folder of its own; the picture is
left in PNG; OUTPUTS is the server's `local_outputs`, where a file is made. No
package, and nothing is clicked or typed.
"""

import base64
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zlib

PANEL = "http://127.0.0.1:18791"


def call(path, body=None, headers=None):
    """The status and the answer, of the page's own origin."""
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(PANEL + path, data, {
        "content-type": "application/json", "origin": PANEL, "sec-fetch-site": "same-origin", **(headers or {})})
    try:
        with urllib.request.urlopen(request, timeout=60) as answer:
            return answer.status, answer.headers, answer.read()
    except urllib.error.HTTPError as answer:
        return answer.code, answer.headers, answer.read()


def colours(png):
    """How many different ones the picture has, and its size: no filter in it."""
    width, height = struct.unpack(">II", png[16:24])
    packed, at = b"", 8
    while at < len(png):
        size = struct.unpack(">I", png[at:at + 4])[0]
        if png[at + 4:at + 8] == b"IDAT":
            packed += png[at + 8:at + 8 + size]
        at += 12 + size
    raw = zlib.decompress(packed)
    line = width * 3 + 1
    assert len(raw) == line * height, "the picture is not whole"
    found = set()
    for y in range(0, height, 7):
        row = raw[y * line + 1:(y + 1) * line]
        found.update(row[x:x + 3] for x in range(0, len(row), 15))
    return width, height, len(found)


def main():
    exe, url, token, out, outputs = sys.argv[1:6]
    folder = tempfile.mkdtemp(prefix="sar-print-")
    with open(os.path.join(folder, "monitor.json"), "w", encoding="utf-8") as book:
        json.dump({"servers": [{"name": "win", "url": url, "token": token}]}, book)
    said = subprocess.run([exe, "monitor", "web-credential", "--dir", folder], capture_output=True, text=True, check=True).stdout
    credential = re.search(r"sarw_[0-9a-f]+", said).group()
    with open(os.path.join(folder, "panel.log"), "w", encoding="utf-8") as log:
        panel = subprocess.Popen([exe, "monitor", "web", "--listen", PANEL.split("//")[1], "--dir", folder], stdout=log, stderr=log)
    try:
        for _ in range(60):
            try:
                call("/login")
                break
            except OSError:
                time.sleep(0.5)
        status, headers, _ = call("/api/web/login", {"credential": credential})
        assert status == 200, status
        session = {"cookie": headers["set-cookie"].split(";")[0]}
        key = json.loads(call("/api/web/agents", {"label": "ci", "acts": {"print": True, "files": True, "pause": True}}, session)[2])["key"]

        def tool(name, **arguments):
            ask = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": {"server": "win", **arguments}}}
            return json.loads(call("/mcp", ask, {"authorization": f"Bearer {key}"})[2])["result"]

        # The panel reads its servers every 15 s: the first may be to come.
        for _ in range(20):
            start = time.monotonic()
            result = tool("screenshot")
            if not result["isError"]:
                break
            time.sleep(2)
        text = result["content"][0]["text"]
        assert not result["isError"], text
        took = time.monotonic() - start
        path = json.loads(text)["link"][len(PANEL):]
        status, _, body = call(path, {})
        assert status == 200, (status, body[:300])
        png = base64.b64decode(json.loads(body)["png"])
        with open(out, "wb") as picture:
            picture.write(png)
        width, height, found = colours(png)
        print(f"the desktop in {took:.1f} s: {width}x{height}, {len(png) // 1024} KiB, {found} colours")
        assert f"{width}x{height}" == json.loads(text)["size"]
        assert found > 1, "a picture of one colour: nothing of the desktop came"
        assert call(path, {})[0] == 410, "the link showed the picture twice"

        def told(name, **arguments):
            result = tool(name, **arguments)
            assert not result["isError"], result["content"][0]["text"]
            return json.loads(result["content"][0]["text"])

        content = os.urandom(3 << 20)
        os.makedirs(os.path.join(outputs, "acme"), exist_ok=True)
        with open(os.path.join(outputs, "acme", "relatório março.bin"), "wb") as report:
            report.write(content)
        listed = [f["file"] for f in told("output_files", name_has="março")["files"]]
        assert listed == ["acme/relatório março.bin"], listed
        path = told("file_link", file=listed[0])["link"][len(PANEL):]
        status, headers, body = call(path, {})
        assert (status, body == content) == (200, True), (status, len(body))
        assert "relat%C3%B3rio%20mar%C3%A7o%2Ebin" in headers["content-disposition"], headers["content-disposition"]
        assert call(path, {})[0] == 410, "the link gave the file twice"

        def paused():
            ask = urllib.request.Request(url + "/health", headers={"authorization": f"Bearer {token}"})
            with urllib.request.urlopen(ask, timeout=20) as answer:
                return json.load(answer)["draining"]

        told("pause_server")
        assert paused(), "the server was not paused"
        told("resume_server")
        assert not paused(), "the server was not resumed"
        assert told("coming_up")["servers_not_read"] == [], "the repeats were not read"
        print("a file of 3 MiB came whole, once; the server was paused and resumed")
    finally:
        panel.terminate()
        panel.wait(timeout=20)


if __name__ == "__main__":
    main()
