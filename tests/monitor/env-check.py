#!/usr/bin/env python3
"""Real Docker regression: exact env delivery, image identity and cancellation.
Run as the task user with Docker access; only its own jobs/processes are removed.
"""
import json
import os
import pathlib
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def main():
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    image = 'python:3-alpine'
    subprocess.run(['docker', 'pull', image], check=True, stdout=subprocess.DEVNULL)
    worker_port, panel_port = free_port(), free_port()
    while panel_port == worker_port:
        panel_port = free_port()
    worker = f'http://127.0.0.1:{worker_port}'
    panel = f'http://127.0.0.1:{panel_port}'
    token = secrets.token_hex(24)
    jobs = []
    repeats = []
    processes = []
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(base, path, body=None, method=None):
        headers = {'Authorization': 'Bearer ' + token, 'Origin': base, 'Sec-Fetch-Site': 'same-origin'}
        if body is not None:
            headers['Content-Type'] = 'application/json'
        data = json.dumps(body).encode() if body is not None else None
        r = urllib.request.Request(base + path, data=data, headers=headers, method=method)
        try:
            with opener.open(r, timeout=35) as response:
                return response.status, json.load(response)
        except urllib.error.HTTPError as e:
            return e.code, json.load(e)

    def wait_for(fn, timeout=60):
        until = time.monotonic() + timeout
        while time.monotonic() < until:
            try:
                value = fn()
                if value:
                    return value
            except (OSError, ValueError):
                pass
            time.sleep(0.3)
        raise AssertionError('readiness/result timeout')

    with tempfile.TemporaryDirectory(prefix='sar-env-check-') as tmp:
        folder = pathlib.Path(tmp)
        config = folder / 'config.json'
        config.write_text(json.dumps({'listen': f'127.0.0.1:{worker_port}', 'token': token,
            'resource_profile': 'server', 'max_slots': 2, 'allowlist': ['python'],
            'max_job_memory': '256m', 'max_job_cpus': '1', 'max_starting': 0,
            'min_free_memory': '64m', 'min_free_disk': '64m',
            'history_path': str(folder / 'jobs.sqlite'), 'http': True, 'reaper_interval_secs': 1}))
        config.chmod(0o600)
        monitor_dir = folder / 'shutup-and-run'
        monitor_dir.mkdir(mode=0o700)
        book = monitor_dir / 'monitor.json'
        book.write_text(json.dumps({'servers': [{'name': 'test', 'url': worker, 'token': token}]}))
        book.chmod(0o600)
        with (folder / 'process.log').open('wb') as log:
            try:
                processes.append(subprocess.Popen([binary], env={**os.environ, 'SHUTUP_AND_RUN_CONFIG': str(config),
                    'SHUTUP_AND_RUN_REMOTE_MAX_SLOTS': '3'}, stdout=log, stderr=log))
                processes.append(subprocess.Popen([binary, 'monitor', 'serve', '--port', str(panel_port)], env={**os.environ, 'XDG_CONFIG_HOME': tmp}, stdout=log, stderr=log))
                wait_for(lambda: request(worker, '/health')[0] == 200)
                wait_for(lambda: request(panel, '/api/state')[0] == 200)
                running = []
                for _ in range(2):
                    status, job = request(worker, '/v1/jobs', {
                        'image': image, 'command': ['python', '-c', 'import time; time.sleep(90)']})
                    assert status == 202, job
                    jobs.append(job['id'])
                    running.append(job['id'])
                def actual_containers():
                    ids = subprocess.check_output(
                        ['docker', 'ps', '--filter', 'label=shutup-and-run=1',
                         '--format', '{{.Names}}'], text=True)
                    return all(job in ids for job in running)
                wait_for(actual_containers)
                edit = {'max_slots': 1, 'revision': 0, 'operation_id': secrets.token_hex(16)}
                assert request(worker, '/v1/admin/slots', edit, 'PUT')[0] == 200
                _, health = request(worker, '/health')
                assert (health['slots_used'], health['slots_total'], health['slots_free']) == (2, 1, 0)
                assert actual_containers()
                assert request(worker, '/v1/jobs', {'image': image})[0] == 429
                edit = {'max_slots': 2, 'revision': 1, 'operation_id': secrets.token_hex(16)}
                assert request(worker, '/v1/admin/slots', edit, 'PUT')[0] == 200
                for job in running:
                    assert request(worker, '/v1/jobs/' + job, method='DELETE')[0] == 200
                value = ' \r\n"ação🔑\\$=literal{i}{run} '
                assert request(panel, '/api/kv', {'name': 'KEY', 'value': value})[0] == 200
                env = {'API_KEY': '{{kv.KEY}}', 'EMPTY': '', 'EQUALS': 'a=b=c', 'UNICODE': 'ação🔑', 'COPY': '{i}'}
                status, start = request(panel, '/api/env/check', {'name': 'test', 'request': {'image': image, 'env': env}})
                assert status == 200 and start['ok'], 'diagnostic refused'
                job = start['id']
                jobs.append(job)

                def complete():
                    status, result = request(panel, '/api/env/result', {'name': 'test', 'id': job})
                    assert status == 200 and result['ok'], 'diagnostic result failed'
                    return result if result['state'] == 'complete' else None

                result = wait_for(complete)
                assert len(result['variables']) == len(env)
                assert all(v['state'] == 'equal' for v in result['variables']), 'environment changed in transport'
                assert value not in json.dumps(result)
                _, ended = request(worker, '/v1/jobs/' + job)
                assert ended['image_id'].startswith('sha256:')
                assert ended['exit_code'] == 0
                assert not (monitor_dir / 'pushed.json').exists()
                print('PASS: real container received exact values; result hides values; actual image identity recorded')

                # A required value is rejected before dispatch.
                status, _ = request(panel, '/api/push', {'name': 'test', 'required_env': {'KEY': False}, 'request': {'image': image}})
                assert status == 400
                # Stop a repeat; a repeated DELETE must not start/cancel extra work.
                status, repeat = request(worker, '/v1/jobs', {'image': image, 'command': ['python3', '-c', 'import time;time.sleep(12)'], 'env': {'API_KEY': 'old-key', 'KEEP': 'kept', 'OLD': 'remove-me'}, 'repeat': {'after_secs': 30}})
                assert status == 202, 'recurring job refused: ' + str(repeat)
                jobs.append(repeat['id'])
                rid = repeat['repeat_id']
                repeats.append(rid)
                wait_for(lambda: request(worker, '/v1/jobs?state=running')[1]['jobs'])
                def container_env(job_id):
                    read = subprocess.run(['docker', 'inspect', '--format', '{{json .Config.Env}}', 'shutup-and-run-' + job_id], capture_output=True, text=True, check=False)
                    if read.returncode:
                        return None
                    return dict(pair.split('=', 1) for pair in json.loads(read.stdout))
                first = wait_for(lambda: container_env(repeat['id']))
                assert first['API_KEY'] == 'old-key'
                _, metadata = request(panel, '/api/repeats/environment', {'name': 'test', 'id': rid})
                status, saved = request(panel, '/api/repeats/environment/save', {'name': 'test', 'id': rid,
                    'binding': metadata['binding'], 'patch': {'revision': 0, 'edit_id': 'docker-exact-edit',
                        'set': {'API_KEY': '{{kv.KEY}}', 'EMPTY': ''}, 'remove': ['OLD']}})
                assert status == 200 and saved['environment']['revision'] == 1
                assert 'old-key' not in json.dumps(saved) and value not in json.dumps(saved)
                assert container_env(repeat['id'])['API_KEY'] == 'old-key', 'running container was changed'
                target = {'name': 'test', 'id': rid, 'binding': metadata['binding']}
                manage = '/api/automations/manage'
                pause = {**target, 'edit': {'revision': 1, 'paused': True}}
                assert request(panel, manage, pause)[0] == 200
                assert request(panel, manage, pause)[0] == 409
                assert request(worker, '/v1/repeats/' + rid)[1]['state'] == 'paused'
                assert container_env(repeat['id'])['API_KEY'] == 'old-key'
                wait_for(lambda: request(worker, '/v1/repeats/' + rid)[1]['stats']['successes_24h'] == 1)
                _, details = request(panel, manage, target)
                assert details['data']['history']['recent'][0]['id'] == repeat['id']
                assert 'env' not in details['data']['definition']
                assert 'command' not in details['data']['definition']
                assert request(panel, manage, {**target, 'edit': {'revision': 2, 'paused': False}})[0] == 200
                def next_execution():
                    _, current = request(worker, '/v1/repeats/' + rid)
                    if current.get('state') == 'running' and current.get('job') != repeat['id']:
                        return current['job']
                    return None
                next_job = wait_for(next_execution)
                jobs.append(next_job)
                delivered = wait_for(lambda: container_env(next_job))
                assert delivered['API_KEY'] == value and delivered['EMPTY'] == ''
                assert delivered['KEEP'] == 'kept' and 'OLD' not in delivered
                print('PASS: edited recurring env reaches next real container exactly; active container and untouched keys preserved')
                status, stopped = request(panel, '/api/repeats/stop', {'name': 'test', 'id': rid})
                assert status == 200 and stopped['ok']
                status, again = request(worker, '/v1/repeats/' + rid, method='DELETE')
                assert status == 200 and again['already_removed']
                def removed():
                    _, checked = request(panel, '/api/repeats/check', {'name': 'test', 'id': rid})
                    return checked['repeat_removed'] is True and checked['job_ended'] is True
                wait_for(removed)
                assert request(worker, '/v1/repeats')[1]['repeats'] == []
                print('PASS: required env rejects before dispatch; repeat cancellation is confirmed and repeatable')
            finally:
                for repeat_id in repeats:
                    try:
                        request(worker, '/v1/repeats/' + repeat_id, method='DELETE')
                    except (OSError, ValueError):
                        pass
                for job in jobs:
                    subprocess.run(['docker', 'rm', '-f', 'shutup-and-run-' + job], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
                for process in reversed(processes):
                    process.terminate()
                    try:
                        process.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


if __name__ == '__main__':
    main()
