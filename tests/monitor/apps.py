#!/usr/bin/env python3
"""Micro apps from the panel's page to a container and back (1.5.0): a real
server on a real Docker, the web panel over it, and a browser.

    sudo python3 tests/monitor/apps.py target/debug/shutup-and-run

Needs no other micro app on this machine: it says so and stops."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import urllib.request

root = pathlib.Path(__file__).resolve().parents[2]
binary = str(pathlib.Path(sys.argv[1]).resolve())
LABEL, IMAGE, TOKEN = 'shutup-and-run-app', 'shur-apps-page', 'apps-page-token-0123456789'
SERVER, PANEL = 18798, 18799
APP = '''
import http.server, os, sys
VERSION = os.environ.get("VERSION", "1")
if VERSION == "bad":
    print("no KEY was given"); sys.exit(4)
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        kind, body = "text/html", f"<link rel=stylesheet href=/style.css><h1>version {VERSION}</h1>"
        if self.path == "/style.css":
            kind, body = "text/css", "h1 { color: rgb(1, 2, 3) }"
        print("asked", self.path, flush=True)
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()
        self.wfile.write(body.encode())
    def log_message(self, *args): pass
http.server.ThreadingHTTPServer(("0.0.0.0", int(os.environ["PORT"])), Handler).serve_forever()
'''


def docker(*args, check=True):
    return subprocess.run(['docker', *args], stdout=subprocess.PIPE, text=True, check=check).stdout


def answers(url, headers):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for _ in range(150):
        try:
            with opener.open(urllib.request.Request(url, headers=headers), timeout=2) as response:
                return response.status
        except OSError:
            time.sleep(0.1)
    raise RuntimeError(f'{url} did not answer')


if docker('ps', '-aq', '--filter', f'label={LABEL}').strip():
    sys.exit('micro apps are on this machine already: this check would remove them')

with tempfile.TemporaryDirectory(prefix='sar-apps-') as tmp:
    folder = pathlib.Path(tmp)
    image, state, panel = folder / 'image', folder / 'state', folder / 'panel'
    for made in (image, state, panel):
        made.mkdir(mode=0o700)
    (image / 'app.py').write_text(APP)
    (image / 'Dockerfile').write_text('FROM python:3-alpine\nEXPOSE 9000\nCOPY app.py /app.py\nCMD ["python3", "-u", "/app.py"]\n')
    docker('build', '-q', '-t', f'{IMAGE}:1', str(image))
    (state / 'config.json').write_text(json.dumps({
        'token': TOKEN, 'http': True, 'listen': f'127.0.0.1:{SERVER}', 'max_slots': 4, 'allowlist': ['alpine'],
        'resource_profile': 'server', 'max_job_memory': '100m', 'min_free_memory': '100m',
        'history_path': str(state / 'jobs.sqlite'), 'robot_files_dir': str(folder / 'storage')}))
    (panel / 'monitor.json').write_text(json.dumps({'servers': [
        {'name': 'vm-1', 'url': f'http://127.0.0.1:{SERVER}', 'token': TOKEN}]}))
    credential = subprocess.run([binary, 'monitor', 'web-credential', '--dir', str(panel)],
                                stdout=subprocess.PIPE, check=True, text=True).stdout.split()
    credential = next(word for word in credential if word.startswith('sarw_'))
    env = {**os.environ, 'SHUTUP_AND_RUN_NO_RELEASE_CHECK': '1'}
    with (folder / 'log').open('w') as log:
        running = [
            subprocess.Popen([binary, 'serve'], env={**env, 'SHUTUP_AND_RUN_CONFIG': str(state / 'config.json')}, stdout=log, stderr=log),
            subprocess.Popen([binary, 'monitor', 'web', '--dir', str(panel), '--listen', f'127.0.0.1:{PANEL}'], env=env, stdout=log, stderr=log)]
        try:
            answers(f'http://127.0.0.1:{SERVER}/health', {'authorization': f'Bearer {TOKEN}'})
            answers(f'http://127.0.0.1:{PANEL}/login', {})
            subprocess.run(['node', str(root / 'tests/monitor/apps.cjs')], check=True, timeout=150, env={
                **os.environ, 'PANEL': f'http://localhost:{PANEL}', 'HOST': f'apps.localhost:{PANEL}',
                'CREDENTIAL': credential, 'IMAGE': f'{IMAGE}:1'})
            # Files shared by a link and received by one, on the same two.
            robot = folder / 'storage' / 'robots' / 'ACME-1' / 'out'
            robot.mkdir(parents=True)
            (robot / 'report.csv').write_text('a;b\n')
            subprocess.run(['node', str(root / 'tests/monitor/share.cjs')], check=True, timeout=120, env={
                **os.environ, 'PANEL': f'http://localhost:{PANEL}', 'CREDENTIAL': credential})
            left = docker('ps', '-aq', '--filter', f'label={LABEL}').split()
            assert not left, f'{left} left behind'
        except BaseException:
            log.flush()
            print((folder / 'log').read_text()[-4000:], file=sys.stderr)
            raise
        finally:
            for one in running:
                one.terminate()
                one.wait()
            for one in docker('ps', '-aq', '--filter', f'label={LABEL}').split():
                docker('rm', '-f', one, check=False)
            docker('network', 'rm', 'shutup-and-run-apps', check=False)
            docker('rmi', '-f', f'{IMAGE}:1', check=False)
print('micro apps: the page, the address and the container; shared files: the page and the links')
