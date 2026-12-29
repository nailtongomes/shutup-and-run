#!/usr/bin/env python3
"""Small scripts, whole (0.4.10): the light image built from images/python, a
server with nothing on its allowlist for it, and the web panel with a key.

  python3 tests/server/quick.py target/release/shutup-and-run

Checks: a batch from threads runs, each script once, with its env and the
libraries, as nobody; a script by its address; a slot stays free; how one
ended; a cancel; 0.4.11: CALLBACK_URL, and an operations agent's scripts only
on the label sandbox, with a log a person follows; 0.4.12: the scripts a person
checks production with (tests/server/conferir.py); an allowlist image is still needed for anything else; and
quick_scripts = false refuses. Needs Docker and no other container labeled
shutup-and-run=1. It removes what it made; the image stays.
"""
import functools
import http.server
import json
import os
import pathlib
import platform
import random
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor

ROOT = pathlib.Path(__file__).resolve().parents[2]
BIN = str(pathlib.Path(sys.argv[1]).resolve())
IMAGE = 'ghcr.io/nailtongomes/shutup-and-run-python:1'
SERVER, PANEL, FILES = 18931, 18932, 18933
TOKEN = 'token-of-this-test-0123456789abcdef'
os.environ['SHUTUP_AND_RUN_NO_RELEASE_CHECK'] = '1'
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def ask(url, method='GET', body=None, **headers):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, method=method, data=data, headers={
        'Content-Type': 'application/json', **{k.capitalize(): v for k, v in headers.items()}})
    try:
        answer = opener.open(request, timeout=60)
    except urllib.error.HTTPError as e:
        answer = e
    text = answer.read()
    return answer.status, answer.headers, json.loads(text) if text[:1] in (b'{', b'[') else None


def up(url, **headers):
    for _ in range(100):
        try:
            if ask(url, **headers)[0] == 200:
                return
        except OSError:
            pass
        time.sleep(0.2)
    raise SystemExit(f'FAIL: {url} did not answer')


def check(what, good, seen=''):
    print(('PASS' if good else 'FAIL') + f': {what}' + ('' if good else f': {seen}'), flush=True)
    if not good:
        raise SystemExit(1)


if '--no-build' not in sys.argv:
    subprocess.run(['docker', 'build', '-q', '-t', IMAGE, str(ROOT / 'images/python')], check=True)

with tempfile.TemporaryDirectory(prefix='sar-quick-') as tmp:
    folder = pathlib.Path(tmp)
    (folder / 'www').mkdir()
    (folder / 'www/by-address.py').write_text(
        'import os, httpx, requests, bs4\nprint("by address", os.environ["CASE"])\n')
    posts = []

    class Files(http.server.SimpleHTTPRequestHandler):
        def do_POST(self):
            posts.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
            self.send_response(204)
            self.end_headers()

    files = http.server.ThreadingHTTPServer(('0.0.0.0', FILES), functools.partial(Files, directory=str(folder / 'www')))
    threading.Thread(target=files.serve_forever, daemon=True).start()
    bridge = json.loads(subprocess.check_output(['docker', 'network', 'inspect', 'bridge']))[0]['IPAM']['Config'][0]['Gateway']

    def config(quick):
        (folder / 'config.toml').write_text(f'''listen = "127.0.0.1:{SERVER}"
token = "{TOKEN}"
max_slots = 4
allowlist = ["example.com/robot"]
resource_profile = "server"
quick_scripts = {quick}
history_path = "{folder}/jobs.sqlite"
http = true
min_free_memory = "0"
min_free_disk = "0"
''')

    def serve():
        return subprocess.Popen([BIN], env={**os.environ, 'SHUTUP_AND_RUN_CONFIG': str(folder / 'config.toml')},
                                stdout=log, stderr=log)

    panel_dir = folder / 'panel'
    panel_dir.mkdir()
    (panel_dir / 'monitor.json').write_text(json.dumps({'servers': [
        {'name': 'one', 'url': f'http://127.0.0.1:{SERVER}', 'token': TOKEN, 'labels': ['scripts', 'here']}]}))
    credential = subprocess.check_output([BIN, 'monitor', 'web-credential', '--dir', str(panel_dir)],
                                         stderr=subprocess.DEVNULL, text=True).split()[0]
    P, W = f'http://127.0.0.1:{PANEL}', f'http://127.0.0.1:{SERVER}'
    log = (folder / 'log').open('w')
    config('true')
    server = serve()
    panel = subprocess.Popen([BIN, 'monitor', 'web', '--listen', f'127.0.0.1:{PANEL}', '--dir', str(panel_dir)],
                             stdout=log, stderr=log)
    try:
        bearer = f'Bearer {TOKEN}'
        up(W + '/health', authorization=bearer)
        up(P + '/login')
        status, headers, _ = ask(P + '/api/web/login', 'POST', {'credential': credential}, origin=P)
        check('sign in', status == 200, status)
        cookie = headers['Set-Cookie'].split(';')[0]
        _, _, made = ask(P + '/api/web/agents', 'POST', {'label': 'Trial', 'run': {'per_hour': 100}},
                         origin=P, cookie=cookie)
        key = f"Bearer {made['key']}"

        def run(body):
            """What docs/runbooks/rodar-scripts.md tells a caller to do."""
            while True:
                status, headers, answer = ask(P + '/api/run', 'POST', body, authorization=key)
                if 'Retry-After' not in headers:
                    return status, answer
                time.sleep(int(headers['Retry-After']) * (0.3 + random.random() / 3))

        def ended(run_id):
            for _ in range(120):
                answer = ask(f'{P}/api/run/{run_id}', authorization=key)[2]
                if answer['status'] != 'running':
                    return answer
                time.sleep(0.25)
            return answer

        _, _, made_ops = ask(P + '/api/web/agents', 'POST', {'label': 'Ops', 'acts': {'sandbox': True, 'log_link': True}},
                             origin=P, cookie=cookie)
        ops = f"Bearer {made_ops['key']}"

        def tool(name, **arguments):
            answer = ask(P + '/mcp', 'POST', {'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
                                              'params': {'name': name, 'arguments': arguments}}, authorization=ops)[2]
            text = answer['result']['content'][0]['text']
            return text if answer['result']['isError'] else json.loads(text)

        _, _, room = ask(P + '/api/run/servers', authorization=key)
        arch = {'x86_64': 'amd64', 'aarch64': 'arm'}[platform.machine()]
        check(f'the server is there, {arch}, and one of its four slots stays free',
              [(s['server'], s['arch'], s['free']) for s in room['servers']] == [('one', arch, 3)], room)

        code = ('import os, sys, httpx, requests, bs4\n'
                'print("case", os.environ["CASE"], os.getuid(), bs4.BeautifulSoup("<b>x</b>", "html.parser").b.text)\n'
                'sys.exit(3 if os.environ["CASE"] == "2" else 0)\n')
        with ThreadPoolExecutor(8) as pool:
            sent = list(pool.map(lambda n: run({'code': code, 'env': {'CASE': n}, 'where': 'here', 'job_key': f'n-{n}'}), range(8)))
        check('a batch from threads is taken whole', all(s == 202 for s, _ in sent), sent)
        ends = [ended(a['id']) for _, a in sent]
        check('each ran once, with its env and the libraries, as nobody',
              [e['output'] for e in ends] == [f'case {n} 65534 x\n' for n in range(8)], ends)
        check('and says how it ended', [e['exit_code'] for e in ends] == [0, 0, 3, 0, 0, 0, 0, 0]
              and ends[2]['status'] == 'failed', ends)
        status, again = run({'code': code, 'env': {'CASE': 0}, 'job_key': 'n-0'})
        check('the same key starts nothing, and says how that run went',
              (status, again['id'], again['output'], again['exit_code']) == (200, sent[0][1]['id'], 'case 0 65534 x\n', 0), again)

        # 0.4.11: a script told where its result goes, and the server's own word after it.
        _, answer = run({'code': 'import os, httpx\nhttpx.post(os.environ["CALLBACK_URL"], json={"found": 3})',
                         'callback_url': f'http://{bridge}:{FILES}/told', 'job_key': 'tell'})
        end = ended(answer['id'])
        for _ in range(40):
            if len(posts) == 2:
                break
            time.sleep(0.25)
        check('a script posts its result to CALLBACK_URL, and the server how it ended',
              end['exit_code'] == 0 and len(posts) == 2 and posts[0] == {'found': 3} and posts[1]['exit_code'] == 0, (end, posts))

        # The operations agent: only with the label, its log followed by a person.
        said = tool('run_script', code='print(1)')
        check('an agent runs nothing without the label sandbox', 'NO_SERVER' in said, said)
        status, _, labelled = ask(P + '/api/servers', 'POST', {'name': 'one', 'url': W, 'token': '',
                                  'fingerprint': '', 'labels': ['scripts', 'here', 'sandbox']}, origin=P, cookie=cookie)
        check('the label is written', status == 200, labelled)
        time.sleep(2.5)
        mine = tool('run_script', code='import time\nprint("one", flush=True)\ntime.sleep(6)\nprint("two")')
        link = tool('log_link', id=mine['id'])
        path = P + '/l/' + link['link'].rsplit('/', 1)[1]
        seen = []
        for _ in range(60):
            page = ask(path, 'POST', {}, origin=P)[2]
            seen.append(page['text'])
            if not page['running']:
                break
            time.sleep(0.5)
        check('its log is followed while it runs, and whole at the end',
              link['running'] and 'one\n' in seen and (page['text'], page['whole']) == ('one\ntwo\n', True), seen)
        check('the agent reads what its own script printed', tool('run_status', id=mine['id'])['output'] == 'one\ntwo\n')
        past = tool('log_link', id=sent[2][1]['id'])
        path = P + '/l/' + past['link'].rsplit('/', 1)[1]
        first, second = ask(path, 'POST', {}, origin=P), ask(path, 'POST', {}, origin=P)
        check('an ended one is shown once', (first[2]['text'], second[0]) == ('case 2 65534 x\n', 410), (first, second))

        _, answer = run({'script_url': f'http://{bridge}:{FILES}/by-address.py', 'env': {'CASE': 'a'}})
        end = ended(answer['id'])
        check('a script by its address', end['output'] == 'by address a\n', end)

        _, answer = run({'code': 'import time\nprint("here", flush=True)\ntime.sleep(300)'})
        for _ in range(60):
            if ask(f"{P}/api/run/{answer['id']}", authorization=key)[2].get('output'):
                break
            time.sleep(0.25)
        status, _, _ = ask(f"{P}/api/run/{answer['id']}", 'DELETE', authorization=key)
        end = ended(answer['id'])
        check('a cancel stops it', status == 200 and end['status'] == 'failed' and end['output'] == 'here\n', end)

        status, _, said = ask(W + '/v1/jobs', 'POST', {'image': 'ghcr.io/nailtongomes/shutup-and-run-python-other:1'}, authorization=bearer)
        check('a neighbour of its name is not allowed', status == 403, said)

        # What a person runs in production (0.4.12), with a panel of its own.
        done = subprocess.run([sys.executable, str(ROOT / 'tests/server/conferir.py'), BIN, W, TOKEN, bridge])
        check('conferir.py and integrar.py do what they say', done.returncode == 0)

        server.terminate()
        server.wait(30)
        config('false')
        server = serve()
        up(W + '/health', authorization=bearer)
        status, _, said = ask(W + '/v1/jobs', 'POST', {'image': IMAGE, 'env': {'SCRIPT_CODE': 'print(1)'}}, authorization=bearer)
        check('quick_scripts = false refuses it at the server', status == 403, said)
        time.sleep(2.5)
        status, _, said = ask(P + '/api/run', 'POST', {'code': 'print(1)'}, authorization=key)
        check('and the panel says no server takes it', (status, said['code']) == (409, 'NO_SERVER'), said)
        text = (folder / 'log').read_text() + (panel_dir / 'web-access.jsonl').read_text()
        check('no log has the key, the token or a script', not any(s in text for s in (made['key'], made_ops['key'], TOKEN, 'BeautifulSoup')))
    except SystemExit:
        print((folder / 'log').read_text()[-4000:])
        raise
    finally:
        for process in (panel, server):
            process.terminate()
        for process in (panel, server):
            process.wait(30)
        files.shutdown()
        left = subprocess.check_output(['docker', 'ps', '-aq', '--filter', 'label=shutup-and-run=1', '--filter', f'ancestor={IMAGE}'], text=True).split()
        if left:
            subprocess.run(['docker', 'rm', '-f', *left], stdout=subprocess.DEVNULL)
print('all passed')
