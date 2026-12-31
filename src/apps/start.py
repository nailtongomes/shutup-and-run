"""Starts a micro app from its code (src/apps/code.rs), inside its container:
unpacks it, installs what it asks for once, finds what to run, and gives its
place to it. What this file says starts with "shur:".

The code is not to be written to: what an app keeps goes in /data, and one
that writes beside its code hears of it at once, not when it loses a file.
"""

import os
import re
import shutil
import subprocess
import sys
import tarfile

PACK = "/tmp/shur-code.tar.gz"
HOME = "/tmp/shur"
CODE = HOME + "/code"
LIBS = HOME + "/libs"
# The app may be in a folder of its repository.
HERE = os.path.join(CODE, os.environ.get("SHUR_CODE_FOLDER", "")).rstrip("/")
NOTHING = 78
NAMES = ["main.py", "app.py", "server.py", "app/main.py", "src/main.py"]
KINDS = {"FastAPI": "uvicorn", "Starlette": "uvicorn", "Litestar": "uvicorn", "Flask": "flask"}


def say(text):
    print("shur:", text, flush=True)


def stop(text):
    say(text)
    sys.exit(NOTHING)


def unpack():
    part = HOME + "/part"
    shutil.rmtree(part, ignore_errors=True)
    os.makedirs(part)
    with tarfile.open(PACK) as pack:
        # Nothing outside this folder, no device, no owner.
        pack.extractall(part, filter="data")
    inside = [part + "/" + name for name in os.listdir(part)]
    # GitHub puts all of it in one folder, named after the commit.
    root = inside[0] if len(inside) == 1 and os.path.isdir(inside[0]) else part
    os.rename(root, CODE)


def wanted():
    """What to install: `requirements.txt`, or the list of `pyproject.toml`."""
    if os.path.isfile(HERE + "/requirements.txt"):
        return ["-r", HERE + "/requirements.txt"]
    if os.path.isfile(HERE + "/pyproject.toml"):
        import tomllib

        other = ("pyproject.toml has its libraries in a form this does not read: put a requirements.txt beside it"
                 " (with Poetry, poetry export -o requirements.txt)")
        try:
            with open(HERE + "/pyproject.toml", "rb") as file:
                read = tomllib.load(file)
        except ValueError as why:
            stop(f"{other}: {why}")
        project = read.get("project", {})
        poetry = read.get("tool", {}).get("poetry", {}).get("dependencies", {})
        if "dependencies" not in project and (set(poetry) - {"python"} or "dependencies" in project.get("dynamic", [])):
            stop(other)
        return project.get("dependencies", [])
    return []


def install(what):
    command = [sys.executable, "-m", "pip", "install", "--target", LIBS, "--no-cache-dir",
               "--disable-pip-version-check", "--no-warn-script-location", "--root-user-action=ignore",
               "--progress-bar=off", "--quiet", *what]
    if subprocess.call(command, cwd=HERE) != 0:
        # A package with no ready build for this image, more often than not.
        stop("the libraries could not be installed: pip says why above")


def has(module):
    return subprocess.call([sys.executable, "-c", f"import {module}"], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL) == 0


def found():
    """The command of the first file that looks like the app."""
    port, under = os.environ["PORT"], os.environ.get("SHUR_APP_PATH", "")
    for name in NAMES:
        if not os.path.isfile(HERE + "/" + name):
            continue
        with open(HERE + "/" + name, encoding="utf-8", errors="replace") as file:
            made = re.search(r"^(\w+)\s*(?::[^=\n]+)?=\s*(?:\w+\.)?(" + "|".join(KINDS) + r")\(", file.read(), re.M)
        if not made:
            return [sys.executable, "-u", name]
        module, server = name[:-3].replace("/", "."), KINDS[made[2]]
        if name.startswith("src/"):
            module = module[4:]
            os.environ["PYTHONPATH"] += ":" + HERE + "/src"
        if not has(server):
            install([server])
        where = f"{module}:{made[1]}"
        if server == "flask":
            return [sys.executable, "-m", "flask", "--app", where, "run", "--host", "0.0.0.0", "--port", port]
        return [sys.executable, "-m", "uvicorn", where, "--host", "0.0.0.0", "--port", port,
                "--root-path", under, "--proxy-headers", "--forwarded-allow-ips", "*"]
    stop("no " + ", ".join(NAMES) + " here: give the file that starts it one of these names, or say its command")


def main():
    if not os.path.isfile(HOME + "/ready"):
        if not os.path.isfile(PACK):
            stop("the code did not arrive here: change the app, with nothing else, to send it again")
        shutil.rmtree(CODE, ignore_errors=True)
        shutil.rmtree(LIBS, ignore_errors=True)
        unpack()
        if not os.path.isdir(HERE):
            stop("this repository has no folder " + os.environ["SHUR_CODE_FOLDER"])
        what = wanted()
        if what:
            say("installing its libraries")
            install(what)
    os.environ["PYTHONPATH"] = LIBS + ":" + HERE
    os.environ["PATH"] = LIBS + "/bin:" + os.environ.get("PATH", "")
    os.environ.setdefault("PYTHONUNBUFFERED", "1")
    os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
    command = sys.argv[1:] or found()
    for folder, _, _ in os.walk(CODE):
        os.chmod(folder, 0o555)
    open(HOME + "/ready", "w").close()
    os.chdir(HERE)
    say("starting " + " ".join(command[:4]))
    try:
        os.execvp(command[0], command)
    except OSError as why:
        stop(f"{command[0]}: {why.strerror}")


if __name__ == "__main__":
    main()
