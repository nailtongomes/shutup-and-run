#!/usr/bin/env python3
"""examples/scripts against a server that runs already, Linux or Windows: a web
panel of its own, a key, and what a person would do with them (0.4.12).

  python3 tests/server/conferir.py BIN SERVER_URL TOKEN [ADDRESS]

ADDRESS is where the server's scripts reach this machine (127.0.0.1; from a
container, the bridge's gateway). Checks: conferir.py finds the server well,
says so when a script does not do what it should, and integrar.py gets the
callback, with the id and the job_key it was given.
"""
import functools
import http.server
import json
import os
import pathlib
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / 'examples/scripts'
BIN, SERVER, TOKEN = str(pathlib.Path(sys.argv[1]).resolve()), sys.argv[2], sys.argv[3]
HERE = sys.argv[4] if len(sys.argv) > 4 else '127.0.0.1'
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
if hasattr(sys.stdout, 'reconfigure'):
    sys.stdout.reconfigure(encoding='utf-8', errors='replace')


def free():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def ask(path, method='GET', body=None, **headers):
    request = urllib.request.Request(P + path, method=method, data=body and json.dumps(body).encode(), headers={
        'Content-Type': 'application/json', 'Origin': P, **headers})
    with opener.open(request, timeout=30) as answer:
        return answer.headers, json.loads(answer.read() or b'null')


def check(what, good, seen=''):
    print(('PASS' if good else 'FAIL') + f': {what}' + ('' if good else f':\n{seen}'), flush=True)
    if not good:
        raise SystemExit(1)


class Files(http.server.SimpleHTTPRequestHandler):
    posts = []

    def do_GET(self):
        # The folder /broken has one script that does not fail as it should.
        if self.path == '/broken/erro.py':
            self.send_response(200)
            self.end_headers()
            return self.wfile.write(b'print("no error")')
        self.path = self.path.replace('/broken/', '/')
        super().do_GET()

    def do_POST(self):
        self.posts.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


files = http.server.ThreadingHTTPServer(('0.0.0.0', 0), functools.partial(Files, directory=str(SCRIPTS)))
threading.Thread(target=files.serve_forever, daemon=True).start()
base = f'http://{HERE}:{files.server_address[1]}'

with tempfile.TemporaryDirectory(prefix='sar-conferir-') as tmp:
    folder = pathlib.Path(tmp) / 'panel'
    folder.mkdir()
    (folder / 'monitor.json').write_text(json.dumps({'servers': [
        {'name': 'one', 'url': SERVER, 'token': TOKEN, 'labels': ['scripts', 'casa']}]}))
    credential = subprocess.check_output([BIN, 'monitor', 'web-credential', '--dir', str(folder)],
                                         stderr=subprocess.DEVNULL, text=True).split()[0]
    port = free()
    P = f'http://127.0.0.1:{port}'
    env = {**os.environ, 'SHUTUP_AND_RUN_NO_RELEASE_CHECK': '1'}
    with open(pathlib.Path(tmp) / 'log', 'w') as log:
        panel = subprocess.Popen([BIN, 'monitor', 'web', '--listen', f'127.0.0.1:{port}', '--dir', str(folder)],
                                 env=env, stdout=log, stderr=log)
    try:
        for _ in range(150):
            try:
                opener.open(P + '/login', timeout=5).close()
                break
            except OSError:
                time.sleep(0.2)
        headers, _ = ask('/api/web/login', 'POST', {'credential': credential})
        cookie = headers['Set-Cookie'].split(';')[0]
        key = ask('/api/web/agents', 'POST', {'label': 'Conferir', 'run': {'per_hour': 100}}, Cookie=cookie)[1]['key']

        def person(script, *args, **more):
            """As a person runs it, whatever this machine's proxy is."""
            run = {**os.environ, 'PAINEL': P + '/', 'RUN_KEY': key, 'NO_PROXY': '*', 'no_proxy': '*', **more}
            began = time.monotonic()
            done = subprocess.run([sys.executable, str(SCRIPTS / script), *args], env=run, capture_output=True,
                                  timeout=900)
            text = (done.stdout + done.stderr).decode('utf-8', 'replace')
            assert key not in text
            print(f'--- {script} {" ".join(args)}: exit {done.returncode}, {time.monotonic() - began:.0f} s\n{text}', flush=True)
            return done.returncode, text

        code, text = person('conferir.py', '--scripts', base, '--onde', 'casa', '--site', base + '/ola.py',
                            '--aviso', base + '/fim', '--espera', '90')
        check('the server is well, in all seven', code == 0 and text.count(' OK ') == 7 and '7 OK' in text, text)
        for _ in range(40):
            if len(Files.posts) >= 2:
                break
            time.sleep(0.25)
        told = [p for p in Files.posts if 'resultado' in p]
        ended = [p for p in Files.posts if 'run' in p]
        check('two notices, the script\'s and the server\'s, name the same run',
              len(Files.posts) == 2 and told[0]['job_key'] == ended[0]['run']['job_key'] and ended[0]['exit_code'] == 0,
              Files.posts)
        check('with the id the caller was given',
              ask('/api/run/' + ended[0]['run']['id'], Authorization='Bearer ' + key)[1]['status'] == 'done')

        code, text = person('conferir.py', '--scripts', base + '/broken')
        check('a script that does not fail as it should is said', code == 1 and re.search('FALHOU +falha', text), text)
        code, text = person('conferir.py', '--onde', 'marte')
        check('no server to test is not a success', code == 2, text)

        listen = free()
        code, text = person('integrar.py', AVISO=f'http://{HERE}:{listen}/fim/segredo-de-teste', PORTA=str(listen),
                            SCRIPT=base + '/ola.py')
        check('integrar.py is told of the end, and reads the output',
              code == 0 and 'o aviso chegou' in text and '"teste": "olá"' in text and 'done 0' in text, text)
        code, text = person('integrar.py', SCRIPT=base + '/ola.py', ONDE='casa')
        check('and without a callback it asks', code == 0 and 'done 0' in text, text)
    except SystemExit:
        print((pathlib.Path(tmp) / 'log').read_text()[-3000:])
        raise
    finally:
        panel.terminate()
        panel.wait(30)
        files.shutdown()
print('all passed')
