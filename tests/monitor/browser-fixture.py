#!/usr/bin/env python3
"""Run browser regressions against a disposable monitor and documented scene."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import urllib.request

# The tests ask nothing of github.com.
os.environ['SHUTUP_AND_RUN_NO_RELEASE_CHECK'] = '1'

root = pathlib.Path(__file__).resolve().parents[2]
binary = str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='sar-browser-') as tmp:
    folder = pathlib.Path(tmp)
    config = folder / 'shutup-and-run'
    config.mkdir(mode=0o700)
    token = 'demo-token-for-screenshots-0123456789'
    book = config / 'monitor.json'
    book.write_text(json.dumps({'servers': [
        {'name': 'rpa-server', 'url': 'http://127.0.0.1:18905', 'token': token},
        {'name': 'office-box', 'url': 'http://127.0.0.1:18906', 'token': token}]}))
    book.chmod(0o600)
    with (folder / 'fixture.log').open('w') as log:
        scene = subprocess.Popen([sys.executable, str(root / 'scripts/monitor-scene.py'), '18905', token], stdout=log, stderr=log)
        monitor = subprocess.Popen([binary, 'monitor', 'serve', '--port', '18895'], env={**os.environ, 'XDG_CONFIG_HOME': tmp}, stdout=log, stderr=log)
        running = [monitor, scene]
        try:
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            ready = False
            for _ in range(300):
                if scene.poll() is not None or monitor.poll() is not None:
                    raise RuntimeError('fixture stopped before readiness')
                try:
                    with opener.open('http://127.0.0.1:18895/api/state', timeout=2) as response:
                        ready = all(s['health'] for s in json.load(response)['servers'])
                        if ready:
                            break
                except (OSError, ValueError):
                    pass
                time.sleep(0.1)
            assert ready, 'fixture readiness timeout'
            subprocess.run(['node', str(root / 'tests/monitor/browser.cjs')], env={**os.environ, 'URL': 'http://127.0.0.1:18895'}, check=True)
            # A Windows server's own scripts (0.3.16).
            subprocess.run(['node', str(root / 'tests/monitor/scripts.cjs')], env={**os.environ, 'URL': 'http://127.0.0.1:18895'}, check=True)
            # What a server's tasks use, and its capacity set from here (0.4.9).
            subprocess.run(['node', str(root / 'tests/monitor/capacity.cjs')], env={**os.environ, 'URL': 'http://127.0.0.1:18895'}, check=True)
            # A repeat to another server, and the cards' order (0.4.14).
            subprocess.run(['node', str(root / 'tests/monitor/moves.cjs')], env={**os.environ, 'URL': 'http://127.0.0.1:18895'}, check=True)
            # The folders a server keeps for its robots (1.1.0).
            subprocess.run(['node', str(root / 'tests/monitor/files.cjs')], env={**os.environ, 'URL': 'http://127.0.0.1:18895'}, check=True)
            # What a server allows, changed from its card (1.4.0).
            subprocess.run(['node', str(root / 'tests/monitor/permits.cjs')], env={**os.environ, 'URL': 'http://127.0.0.1:18895'}, check=True)
            # The web panel over the same scene: an agent's key and /mcp (0.3.10).
            credential = subprocess.run([binary, 'monitor', 'web-credential', '--dir', str(config)],
                                        stdout=subprocess.PIPE, check=True, text=True).stdout.split()
            credential = next(word for word in credential if word.startswith('sarw_'))
            panel = subprocess.Popen([binary, 'monitor', 'web', '--listen', '127.0.0.1:18897', '--dir', str(config)], stdout=log, stderr=log)
            running.append(panel)
            for _ in range(300):
                assert panel.poll() is None, 'the panel stopped before readiness'
                try:
                    with opener.open('http://127.0.0.1:18897/login', timeout=2):
                        break
                except OSError:
                    time.sleep(0.1)
            subprocess.run(['node', str(root / 'tests/monitor/agents.cjs')],
                           env={**os.environ, 'URL': 'http://127.0.0.1:18897', 'CREDENTIAL': credential, 'TOKEN': token}, check=True)
            # Labels, a key for small scripts and the page How to (0.4.10).
            subprocess.run(['node', str(root / 'tests/monitor/quick.cjs')],
                           env={**os.environ, 'URL': 'http://127.0.0.1:18897', 'CREDENTIAL': credential}, check=True)
            # A server removed and a repeat stopped by mistake, and back (0.4.7).
            subprocess.run(['node', str(root / 'tests/monitor/mistakes.cjs')],
                           env={**os.environ, 'URL': 'http://127.0.0.1:18897', 'CREDENTIAL': credential}, check=True)
            # The sign-in's way back, a timed pause, one Edit, the notices (0.4.8).
            subprocess.run(['node', str(root / 'tests/monitor/comfort.cjs')],
                           env={**os.environ, 'URL': 'http://127.0.0.1:18897', 'CREDENTIAL': credential}, check=True)
            # A client's link by name, over both servers (0.4.3).
            subprocess.run(['node', str(root / 'tests/monitor/links.cjs')],
                           env={**os.environ, 'URL': 'http://127.0.0.1:18897', 'CREDENTIAL': credential}, check=True)
            # A client's link to one file of a robot (1.2.0).
            subprocess.run(['node', str(root / 'tests/monitor/download.cjs')],
                           env={**os.environ, 'URL': 'http://127.0.0.1:18897', 'CREDENTIAL': credential}, check=True)
            # A Windows server's desktop, on a panel with a screens' name (0.3.12).
            desktops = folder / 'desktops'
            desktops.mkdir(mode=0o700)
            (desktops / 'monitor.json').write_text(json.dumps({'servers': [
                {'name': 'win-box', 'url': 'http://127.0.0.1:18908', 'token': token}]}))
            credential = subprocess.run([binary, 'monitor', 'web-credential', '--dir', str(desktops)],
                                        stdout=subprocess.PIPE, check=True, text=True).stdout.split()
            credential = next(word for word in credential if word.startswith('sarw_'))
            running.append(subprocess.Popen([sys.executable, str(root / 'tests/monitor/fake-desktop.py'), '18908', '18905', token], stdout=log, stderr=log))
            # Listening before the panel's first reading of it.
            for _ in range(300):
                try:
                    with opener.open('http://127.0.0.1:18908/sent', timeout=2):
                        break
                except OSError:
                    time.sleep(0.1)
            panel = subprocess.Popen([binary, 'monitor', 'web', '--listen', '127.0.0.1:18898', '--dir', str(desktops),
                                      '--screen-url', 'http://127.0.0.1:18899', '--screen-listen', '127.0.0.1:18899'], stdout=log, stderr=log)
            running.append(panel)
            for _ in range(300):
                assert panel.poll() is None, 'the panel of desktops stopped before readiness'
                try:
                    with opener.open('http://127.0.0.1:18898/login', timeout=2):
                        break
                except OSError:
                    time.sleep(0.1)
            subprocess.run(['node', str(root / 'tests/monitor/desktop.cjs')],
                           env={**os.environ, 'URL': 'http://127.0.0.1:18898', 'CREDENTIAL': credential, 'SENT': 'http://127.0.0.1:18908/sent'}, check=True)
        finally:
            for process in running:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
