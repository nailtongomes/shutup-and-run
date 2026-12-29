"""Runs one small Python script, given by its address or its text.

SCRIPT_URL   http or https; `#sha256=HEX` at the end holds its content. The
             page of a gist or of a file on GitHub becomes the file itself.
SCRIPT_CODE  the script itself, when there is no address.

The script gets the rest of the environment, without those two, in an empty
folder of its own. Its exit code is the job's; 78 is this file's: there was no
script to run, and the last line says why.

The same file runs in the light image and on a Windows server (src/quick.rs).
"""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

NOTHING = 78
MAX_BYTES = 1024 * 1024
TRIES = 3
PREFIX = "sar-script-"


class NoScript(Exception):
    pass


def raw_address(url):
    """The file behind the page a person copies the address of."""
    gist = re.fullmatch(r"https://gist\.github\.com/([^/?#]+/[0-9a-f]+)/?", url)
    if gist:
        return f"https://gist.githubusercontent.com/{gist[1]}/raw"
    blob = re.fullmatch(r"https://github\.com/([^/?#]+/[^/?#]+)/blob/([^?#]+)", url)
    if blob:
        return f"https://raw.githubusercontent.com/{blob[1]}/{blob[2]}"
    return url


def shown(url):
    """An address in a log goes without its query and login: they may be keys."""
    return re.sub(r"//[^/@]*@", "//", url.split("?")[0].split("#")[0])


def fetch(address):
    import httpx

    url, _, fragment = address.partition("#")
    pin = fragment[7:].lower() if fragment.startswith("sha256=") else None
    url = raw_address(url)
    if not re.match(r"https?://", url):
        raise NoScript("the script's address starts with http:// or https://")
    why = ""
    for attempt in range(TRIES):
        if attempt:
            time.sleep(2 * attempt)
        try:
            with httpx.stream("GET", url, timeout=30, follow_redirects=True) as answer:
                if answer.status_code >= 500:
                    why = f"the site answered {answer.status_code}"
                    continue
                if answer.status_code != 200:
                    raise NoScript(f"{shown(url)}: the site answered {answer.status_code}")
                body = b""
                for piece in answer.iter_bytes():
                    body += piece
                    if len(body) > MAX_BYTES:
                        raise NoScript(f"{shown(url)}: a script over 1 MiB")
                break
        except httpx.HTTPError as err:
            why = type(err).__name__
    else:
        raise NoScript(f"{shown(url)} could not be fetched: {why}")
    if pin and hashlib.sha256(body).hexdigest() != pin:
        raise NoScript(f"{shown(url)}: its content is not the one sha256= names")
    if re.match(rb"(?:\xef\xbb\xbf)?\s*<(!doctype|html)", body, re.I):
        raise NoScript(f"{shown(url)} is a web page, not a script: use the address of the file itself")
    return body


def script():
    address = os.environ.pop("SCRIPT_URL", "").strip()
    code = os.environ.pop("SCRIPT_CODE", "")
    if address:
        return fetch(address)
    if code.strip():
        return code.encode()
    raise NoScript("neither SCRIPT_URL nor SCRIPT_CODE was given")


def forget_old():
    """Folders a run that was ended left behind: Windows keeps them."""
    base = tempfile.gettempdir()
    for name in os.listdir(base):
        path = os.path.join(base, name)
        try:
            if name.startswith(PREFIX) and time.time() - os.path.getmtime(path) > 2 * 86400:
                shutil.rmtree(path, ignore_errors=True)
        except OSError:
            pass


def main():
    try:
        body = script()
    except NoScript as why:
        print(f"no script to run: {why}", file=sys.stderr, flush=True)
        return NOTHING
    folder = tempfile.mkdtemp(prefix=PREFIX)
    path = os.path.join(folder, "script.py")
    with open(path, "wb") as file:
        file.write(body)
    os.environ.setdefault("PYTHONUNBUFFERED", "1")
    os.environ.setdefault("PYTHONIOENCODING", "utf-8")
    command = [sys.executable, path, *sys.argv[1:]]
    if os.name != "nt":
        os.chdir(folder)
        os.execv(sys.executable, command)
    forget_old()
    code = subprocess.call(command, cwd=folder)
    shutil.rmtree(folder, ignore_errors=True)
    return code


if __name__ == "__main__":
    sys.exit(main())
