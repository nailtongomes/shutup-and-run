#!/usr/bin/env python3
"""Estresse de um servidor Windows do shutup-and-run, numa instância isolada.

Sobe uma SEGUNDA instância do .exe já instalado, em outra porta, com config,
histórico, token e scripts próprios, numa pasta temporária. Não lê nem muda a
config do servidor de verdade, não usa o relay e não chama nada fora desta
máquina. A carga, porém, é real: rode numa VM de teste, sem tarefas suas.

    python estresse.py --exe C:\\ProgramData\\shutup-and-run\\shutup-and-run.exe
    python estresse.py --exe ... --slots 8 --churn 300 --log-mib 1024
    python estresse.py --exe ... --only rajada,cancelar

O roteiro para quem roda, com o que tentar além daqui e o relatório a devolver:
docs/RUNBOOK-ESTRESSE.pt-BR.md. O CI roda uma versão curta no Windows.

Só a biblioteca padrão do Python 3.8+. Sai com 1 se alguma regra foi quebrada.
OK e FALHA são regras do serviço. MEDIDA é um número, para comparar versões.
"""
import argparse
import concurrent.futures as cf
import ctypes
import http.client
import http.server
import json
import os
import secrets
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time

WIN = os.name == "nt"

SCRIPTS = {
    "ok.py": "import sys\nprint('ola', *sys.argv[1:])\nsys.exit(0)\n",
    "sete.py": "import sys\nsys.exit(7)\n",
    "args.py": "import json, sys\nprint('ARGS ' + json.dumps(sys.argv[1:]))\n",
    "dorme.py": (
        "import subprocess, sys, time\n"
        "n = int(sys.argv[1]) if len(sys.argv) > 1 else 1\n"
        "kids = [subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(900)']) for _ in range(n)]\n"
        "print('FILHOS ' + ' '.join(str(k.pid) for k in kids), flush=True)\n"
        "time.sleep(900)\n"
    ),
    "tagarela.py": (
        "import sys\n"
        "mib = int(sys.argv[1])\n"
        "line = 'x' * 1023 + '\\n'\n"
        "for _ in range(mib):\n    sys.stdout.write(line * 1024)\n"
        "sys.stdout.flush()\nprint('FIM', flush=True)\nimport time; time.sleep(3)\n"
    ),
    "memoria.py": (
        "import sys\nheld = []\n"
        "for n in range(1, 17):\n"
        "    try:\n        held.append(bytearray(64 * 1024 * 1024))\n"
        "    except MemoryError:\n        print('RECUSADA em', n * 64, 'MiB'); sys.exit(1)\n"
        "print('NUNCA RECUSADA')\n"
    ),
    "acentos.py": "print('ação, coração, €')\n",
    "eco.bat": "@echo off\r\necho BAT %1 %2\r\n",
}


class Files(http.server.BaseHTTPRequestHandler):
    """O endereço dos scripts, que falha quando mandam."""
    mode = "ok"
    version = 1
    turn = 0

    def do_GET(self):
        name = self.path.rsplit("/", 1)[-1]
        if Files.mode == "500":
            return self.send_error(500)
        if Files.mode == "404" or (name not in SCRIPTS and name not in ("muda.py", "pasta.py")):
            return self.send_error(404)
        if name == "pasta.py":  # outro a cada pedido, grande, com o começo igual ao fim
            Files.turn += 1
            SCRIPTS[name] = f"a = {Files.turn}\n" + "# x\n" * 50000 + f"print('INTEIRO' if a == {Files.turn} else 'MISTURADO')\n"
        body = f"print('versao {Files.version}')\n" if name == "muda.py" else SCRIPTS[name]
        tag = f'"{name}-{Files.version if name == "muda.py" else Files.turn if name == "pasta.py" else 1}"'
        if self.headers.get("If-None-Match") == tag:
            self.send_response(304)
            self.end_headers()
            return
        data = body.encode("utf-8")
        self.send_response(200)
        self.send_header("ETag", tag)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


class Files_Server(http.server.ThreadingHTTPServer):
    request_queue_size = 256
    daemon_threads = True


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


HELD = {}


def hold(pids):
    """Segura cada processo enquanto vive. O Windows dá logo a outro o número de
    um que acabou, até ao tasklist que pergunta por ele; o de um seguro, não."""
    if WIN:
        k = ctypes.WinDLL("kernel32", use_last_error=True)
        k.OpenProcess.restype = ctypes.c_void_p
        k.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_uint32]
        for pid in pids:
            handle = k.OpenProcess(0x100000, 0, pid)  # SYNCHRONIZE
            if handle:
                HELD[pid] = handle
    return pids


def alive(pid):
    if pid in HELD:
        k = ctypes.WinDLL("kernel32", use_last_error=True)
        k.WaitForSingleObject.restype = ctypes.c_uint32
        k.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        return k.WaitForSingleObject(HELD[pid], 0) != 0  # 0: acabou
    if WIN:
        out = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH", "/FO", "CSV"], capture_output=True, text=True, errors="replace").stdout
        return f'"{pid}"' in out
    try:
        with open(f"/proc/{pid}/stat") as f:
            return f.read().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError:
        return False


def process_cost(pid):
    """(memória em MiB, handles, memória reservada em MiB) de um processo."""
    if not WIN:
        with open(f"/proc/{pid}/statm") as f:
            mib = int(f.read().split()[1]) * 4096 / 2**20
        return mib, len(os.listdir(f"/proc/{pid}/fd")), mib

    class Counters(ctypes.Structure):
        _fields_ = [("cb", ctypes.c_uint32), ("faults", ctypes.c_uint32)] + [(f"f{i}", ctypes.c_size_t) for i in range(8)]

    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.OpenProcess.restype = ctypes.c_void_p
    k.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_uint32]
    k.K32GetProcessMemoryInfo.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32]
    k.GetProcessHandleCount.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    k.CloseHandle.argtypes = [ctypes.c_void_p]
    handle = k.OpenProcess(0x1000, 0, pid)
    counters, handles = Counters(), ctypes.c_uint32()
    counters.cb = ctypes.sizeof(counters)
    k.K32GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb)
    k.GetProcessHandleCount(handle, ctypes.byref(handles))
    k.CloseHandle(handle)
    # f1: WorkingSetSize; f6: PagefileUsage, o que o limite de uma tarefa conta.
    return counters.f1 / 2**20, handles.value, counters.f6 / 2**20


class Bench:
    def __init__(self, a):
        self.a = a
        self.work = tempfile.mkdtemp(prefix="sar-estresse-")
        # Um Python parado ocupa uns 5 MiB: o que `processos` abre tem de caber,
        # ou a tarefa morre no limite de memória antes de responder.
        self.many_mib = max(256, 64 + 8 * a.procs)
        self.token = secrets.token_hex(32)
        self.port = free_port()
        self.lines, self.failed = [], 0
        files = Files_Server(("127.0.0.1", 0), Files)
        threading.Thread(target=files.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{files.server_port}/rpa/"
        self.config = os.path.join(self.work, "config.json")
        self.folder = os.path.join(self.work, "da maquina")
        os.mkdir(self.folder)
        with open(self.config, "w", encoding="ascii") as f:
            json.dump({
                "listen": f"127.0.0.1:{self.port}", "http": True, "token": self.token,
                "max_slots": a.slots, "resource_profile": "server", "allowlist": [self.base],
                "local_scripts": self.folder.replace("\\", "/"), "python": sys.executable, "min_free_disk": "2g", "min_free_memory": "512m",
                "max_job_memory": f"{self.many_mib}m", **({"max_starting": a.starting} if a.starting is not None else {}), "history_path": os.path.join(self.work, "jobs.sqlite").replace("\\", "/"),
            }, f)
        self.server = None

    # ---- o que se diz

    def say(self, kind, text):
        self.failed += kind == "FALHA"
        self.lines.append(f"{kind}: {text}")
        print(self.lines[-1].encode(sys.stdout.encoding or "utf-8", "replace").decode(sys.stdout.encoding or "utf-8"), flush=True)

    def rule(self, ok, text, seen=""):
        self.say("OK" if ok else "FALHA", text + ("" if ok or seen == "" else f" (visto: {str(seen)[:300]})"))

    # ---- o servidor

    def up(self):
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("SHUTUP_AND_RUN_")}
        env["SHUTUP_AND_RUN_CONFIG"] = self.config
        with open(os.path.join(self.work, "server.log"), "ab") as log:
            self.server = subprocess.Popen([self.a.exe, "serve"], env=env, stdout=log, stderr=log, stdin=subprocess.DEVNULL)
        for _ in range(120):
            if self.server.poll() is not None:
                raise SystemExit(f"o servidor de teste saiu com {self.server.returncode}: veja {self.work}")
            try:
                if self.api("GET", "/health")[0] == 200:
                    return
            except OSError:
                pass
            time.sleep(0.5)
        raise SystemExit(f"o servidor de teste não respondeu: veja {self.work}")

    def api(self, method, path, body=None, token=None, raw=None, timeout=30):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        try:
            data = raw if raw is not None else None if body is None else json.dumps(body).encode()
            c.request(method, path, data, {"Authorization": "Bearer " + (token or self.token), "Content-Type": "application/json"})
            r = c.getresponse()
            text = r.read()
            try:
                return r.status, json.loads(text), r.headers
            except ValueError:
                return r.status, None, r.headers
        finally:
            c.close()

    def push(self, script, *args, **more):
        body = {"image": self.base + script, "timeout_secs": 600, "memory": "128m", **more}
        if args:
            body["command"] = [str(x) for x in args]
        return self.api("POST", "/v1/jobs", body)

    def ended(self, job, secs=90):
        end = time.time() + secs
        while time.time() < end:
            seen = self.api("GET", f"/v1/jobs/{job}?logs=true")[1]
            if seen and seen.get("ended_at") is not None:
                return seen
            time.sleep(0.25)
        return {}

    def idle(self, secs=60):
        end = time.time() + secs
        while time.time() < end:
            if self.api("GET", "/health")[1]["slots_used"] == 0:
                return True
            time.sleep(0.25)
        return False

    def children(self, job, secs=30):
        end = time.time() + secs
        while time.time() < end:
            logs = (self.api("GET", f"/v1/jobs/{job}?logs=true")[1] or {}).get("logs") or ""
            for line in logs.splitlines():
                if line.startswith("FILHOS "):
                    return hold([int(p) for p in line.split()[1:]])
            time.sleep(0.25)
        return []

    def fill(self, kids=1, **more):
        """Todas as vagas ocupadas por scripts que dormem: ids e filhos."""
        ids = []
        end = time.time() + 60
        while len(ids) < self.a.slots and time.time() < end:
            status, seen, _ = self.push("dorme.py", kids, **more)
            if status == 202:
                ids.append(seen["id"])
            else:
                time.sleep(0.5)
        return ids, [p for i in ids for p in self.children(i)]

    # ---- as fases

    def rajada(self):
        """Muitos pedidos ao mesmo tempo: aceita só as vagas, recusa o resto com motivo."""
        def one(_):
            t = time.time()
            status, seen, headers = self.push("dorme.py")
            return status, seen, headers.get("Retry-After"), time.time() - t
        with cf.ThreadPoolExecutor(min(self.a.burst, 1000)) as pool:
            got = list(pool.map(one, range(self.a.burst)))
        took = [g for g in got if g[0] == 202]
        no = [g for g in got if g[0] != 202]
        self.rule(0 < len(took) <= self.a.slots, f"{self.a.burst} pedidos juntos em {self.a.slots} vagas: {len(took)} aceitos, nunca mais que as vagas")
        self.rule(all(g[0] in (429, 503) and g[1] and g[1].get("reason") and g[2] for g in no), "cada recusa tem motivo e Retry-After", {(g[0], str(g[1])) for g in no if g[0] not in (429, 503)})
        self.rule(self.api("GET", "/health")[1]["slots_used"] == len(took), "as vagas em uso são as aceitas")
        times = sorted(g[3] for g in got)
        self.say("MEDIDA", f"resposta na rajada: metade em {statistics.median(times)*1000:.0f} ms, 95% em {times[int(len(times)*.95)]*1000:.0f} ms, pior {times[-1]*1000:.0f} ms")
        with cf.ThreadPoolExecutor(16) as pool:
            list(pool.map(lambda g: self.api("DELETE", f"/v1/jobs/{g[1]['id']}"), took))
        self.rule(self.idle(), "todas as vagas voltam depois de cancelar")

    def repetido(self):
        """O mesmo job_key pedido 50 vezes ao mesmo tempo roda uma vez."""
        with cf.ThreadPoolExecutor(50) as pool:
            got = list(pool.map(lambda _: self.push("ok.py", job_key="mesma-tarefa"), range(50)))
        ids = {g[1]["id"] for g in got if g[0] in (200, 202)}
        self.rule(len(ids) == 1 and sum(g[0] == 202 for g in got) == 1, "50 pedidos com o mesmo job_key: uma tarefa só", [g[0] for g in got])
        self.idle()

    def giro(self):
        """Tarefas curtas sem parar: vazão, memória e handles do servidor."""
        before = process_cost(self.server.pid)
        end, done, wrong, times, lock = time.time() + self.a.churn, [0], [], [], threading.Lock()

        def loop(n):
            i = 0
            while time.time() < end:
                i += 1
                t = time.time()
                script, code = (("ok.py", 0), ("sete.py", 7))[i % 2]
                status, seen, _ = self.push(script)
                if status != 202:
                    time.sleep(0.2)
                    continue
                last = self.ended(seen["id"])
                with lock:
                    done[0] += 1
                    times.append(time.time() - t)
                    if last.get("exit_code") != code:
                        wrong.append((script, last.get("exit_code"), last.get("reason")))
        threads = [threading.Thread(target=loop, args=(n,)) for n in range(self.a.slots)]
        [t.start() for t in threads]
        [t.join() for t in threads]
        self.idle()
        after = process_cost(self.server.pid)
        self.rule(done[0] > 0 and not wrong, f"{done[0]} tarefas curtas, cada uma com o seu código de saída", wrong[:5])
        self.say("MEDIDA", f"{done[0] / self.a.churn * 60:.0f} tarefas por minuto; servidor: {before[0]:.0f} -> {after[0]:.0f} MiB, {before[1]} -> {after[1]} handles")
        if times:
            self.say("MEDIDA", f"do pedido ao fim de uma tarefa que dura menos de 1 s: metade em {statistics.median(times):.1f} s, pior {max(times):.1f} s, {sum(t > 5 for t in times)} acima de 5 s")
        self.rule(done[0] / self.a.churn >= 1, "tarefas curtas não esperam na fila de início (mais de 60 por minuto)", done[0])
        self.rule(after[0] < before[0] + 100 and after[1] < before[1] + 200, "a memória e os handles do servidor não disparam")

    def cancelar(self):
        """Cancelar tudo de uma vez não deixa processo órfão."""
        ids, kids = self.fill(5)
        with cf.ThreadPoolExecutor(16) as pool:
            list(pool.map(lambda i: self.api("DELETE", f"/v1/jobs/{i}"), ids))
        free = self.idle()
        time.sleep(2)
        left = [p for p in kids if alive(p)]
        self.rule(free and len(kids) == 5 * len(ids) and not left, f"{len(ids)} tarefas com {len(kids)} filhos canceladas juntas: nenhum processo sobra", left or len(kids))

    def prazo(self):
        """timeout_secs encerra a tarefa e os filhos."""
        ids, kids = self.fill(1, timeout_secs=8)
        ends = [self.ended(i, 60) for i in ids]
        time.sleep(1)
        self.rule(kids and all(e.get("ended_at") for e in ends) and not [p for p in kids if alive(p)], "as tarefas que passam do prazo terminam, com os filhos", [e.get("reason") for e in ends])
        self.say("MEDIDA", f"motivo gravado: {sorted({str(e.get('reason')) for e in ends})}")
        self.idle()

    def processos(self):
        """Um script que abre muitos processos."""
        status, seen, _ = self.push("dorme.py", self.a.procs, memory=f"{self.many_mib}m")
        kids = self.children(seen["id"], 90) if status == 202 else []
        time.sleep(2)  # já crescidos: o cancelamento encontra todos vivos
        living = sum(alive(p) for p in kids)
        taken = sum(process_cost(p)[2] for p in kids if alive(p))
        t = time.time()
        health = self.api("GET", "/health")[0]
        self.say("MEDIDA", f"{len(kids)} processos abertos por uma tarefa; /health em {(time.time() - t)*1000:.0f} ms")
        if status == 202:
            self.api("DELETE", f"/v1/jobs/{seen['id']}")
        self.idle()
        time.sleep(3)
        left = [p for p in kids if alive(p)]
        end = (self.api("GET", f"/v1/jobs/{seen['id']}")[1] or {}) if status == 202 else {"status": status, "reason": seen}
        why = {k: end.get(k) for k in ("status", "reason", "exit_code", "oom_killed")}
        self.say("MEDIDA", f"memória reservada pelos {living} processos: {taken:.0f} MiB, de {self.many_mib} da tarefa")
        self.rule(health == 200 and living == len(kids) == self.a.procs and not left, "o cancelamento encerra todos", f"/health {health}, {len(kids)} filhos, {living} vivos antes, {left} depois, a tarefa: {why}")

    def log(self):
        """Um script que imprime sem parar."""
        disk = shutil.disk_usage(self.work).free
        if disk < (self.a.log_mib + 4096) * 2**20:
            return self.say("MEDIDA", "pulada: pouco disco livre para o teste de log")
        status, seen, _ = self.push("tagarela.py", self.a.log_mib)
        worst, big, end, cost = 0, 0, time.time() + 300, process_cost(self.server.pid)[0]
        while status == 202 and time.time() < end:
            t = time.time()
            now = self.api("GET", f"/v1/jobs/{seen['id']}")[1]
            worst = max(worst, time.time() - t)
            big = max([big] + [os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(self.work) for f in fs if f.endswith(".out") and os.path.exists(os.path.join(d, f))])
            if now.get("ended_at") is not None:
                break
            time.sleep(0.05)
        last = self.ended(seen["id"], 10) if status == 202 else {}
        self.rule(last.get("exit_code") == 0 and "FIM" in (last.get("logs") or ""), f"{self.a.log_mib} MiB de saída: a tarefa termina e o fim do log é guardado", {k: last.get(k) for k in ("exit_code", "reason")})
        self.say("MEDIDA", f"o servidor cresceu {process_cost(self.server.pid)[0] - cost:.0f} MiB; pior resposta da API durante: {worst*1000:.0f} ms")
        self.rule(big == 0 and process_cost(self.server.pid)[0] < cost + 50, "a saída não vai para o disco nem cresce na memória", f"{big / 2**20:.0f} MiB em disco")

    def memoria(self):
        """Limite de memória da tarefa."""
        if not WIN:
            return self.say("MEDIDA", "pulada: o limite de memória é do Windows (Job Object)")
        last = self.ended(self.push("memoria.py", memory="256m")[1]["id"])
        logs = last.get("logs") or ""
        self.rule("NUNCA" not in logs and (last.get("oom_killed") or "RECUSADA" in logs), "quem passa de 256 MiB é recusado", logs or last)

    def hostil(self):
        """Pedidos errados ou maldosos: a resposta certa, e nada roda."""
        ok = self.base + "ok.py"
        cases = [
            ("JSON quebrado", 400, dict(raw=b"{nao")), ("campo desconhecido", 400, dict(body={"image": ok, "mounts": ["C:\\"]})),
            ("corpo de 70 KiB", 413, dict(raw=b"{" + b" " * 70 * 1024 + b"}")), ("fora da lista", 403, dict(body={"image": "https://fora.example/rpa/x.py"})),
            ("subir de pasta", 400, dict(body={"image": self.base + "../x.py"})), ("percentual", 400, dict(body={"image": self.base + "%2e%2e/x.py"})),
            ("caminho do disco", 400, dict(body={"image": "C:\\Windows\\System32\\calc.exe"})), ("imagem Docker", 400, dict(body={"image": "alpine"})),
            ("129 variáveis", 400, dict(body={"image": ok, "env": {f"V{i}": "x" for i in range(129)}})),
            ("33 argumentos", 400, dict(body={"image": ok, "command": ["x"] * 33})), ("prazo absurdo", 400, dict(body={"image": ok, "timeout_secs": 10**9})),
            ("argumento vazio", 400, dict(body={"image": ok, "command": [""]})),
            ("memória absurda", 400, dict(body={"image": ok, "memory": "900g"})),
        ]
        bad = [(what, got) for what, want, how in cases for got in [self.api("POST", "/v1/jobs", **how)[0]] if got != want]
        self.rule(not bad, f"{len(cases)} pedidos errados, cada um com a sua recusa", bad)
        odd = ['a b', 'c"d', "e&f", "g|h", "%PATH%", "^i", "j>k", "ç", "\\"]
        logs = self.ended(self.push("args.py", *odd)[1]["id"]).get("logs") or ""
        self.rule("ARGS " in logs and json.loads(logs.split("ARGS ", 1)[1].splitlines()[0]) == odd, "argumentos com símbolos chegam iguais a um .py", logs)
        if WIN:
            mark = os.path.join(self.work, "escapou.txt")
            last = self.ended(self.push("eco.bat", "a&echo>" + mark, "b")[1]["id"])
            self.rule(not os.path.exists(mark), "um argumento com & não vira outro comando num .bat", last.get("logs") or "arquivo criado pelo argumento")

    def acentos(self):
        """Acentos na saída de um script Python."""
        last = self.ended(self.push("acentos.py")[1]["id"])
        good = "ação, coração, €" in (last.get("logs") or "")
        self.rule(good and last.get("exit_code") == 0, "os acentos da saída chegam certos", last.get("logs"))

    def origem(self):
        """O endereço dos scripts muda, cai e some."""
        logs = lambda: self.ended(self.push("muda.py")[1]["id"])
        first = logs().get("logs") or ""
        Files.version = 2
        second = logs().get("logs") or ""
        self.rule("versao 1" in first and "versao 2" in second, "um script mudado no endereço é buscado de novo", (first, second))
        Files.mode = "500"
        third = logs().get("logs") or ""
        self.rule("versao 2" in third, "com o endereço em erro 500, roda a última cópia", third)
        Files.mode = "404"
        fourth = logs()
        self.rule(fourth.get("exit_code") != 0, "com 404, a tarefa falha em vez de rodar a cópia", fourth)
        Files.mode = "ok"

    def pasta(self):
        """A pasta de scripts da máquina: baixar, desfazer e rodar, tudo junto."""
        name, fetch, undo = "local:pasta.py", "/v1/scripts/fetch", "/v1/scripts/undo"
        first = self.api("POST", fetch, {"url": self.base + "pasta.py"})
        self.rule(first[0] == 200, "um script é baixado para a pasta", first[:2])
        ran = []

        def one(i):
            if i % 3 == 0:
                return self.api("POST", fetch, {"url": self.base + "pasta.py"})[0]
            if i % 3 == 1:
                return self.api("POST", undo, {"image": name})[0]
            status, seen, _ = self.api("POST", "/v1/jobs", {"image": name})
            if status == 202:
                ran.append(self.ended(seen["id"]).get("logs") or "")
            return 200 if status == 202 else status
        with cf.ThreadPoolExecutor(12) as pool:
            got = list(pool.map(one, range(90)))
        self.rule(set(got) <= {200, 404, 409, 429, 503}, "90 trocas, desfazimentos e execuções juntos: cada um feito ou recusado", sorted(set(got)))
        self.rule(ran and all(r.strip() == "INTEIRO" for r in ran), f"{len(ran)} execuções no meio das trocas: sempre um script inteiro", [r[-200:] for r in ran if r.strip() != "INTEIRO"][:3])
        left = sorted(f for f in os.listdir(self.folder) if f != "pasta.py" and not (f.startswith("pasta.py.") and f.endswith(".bak")))
        self.rule(not left, "nenhum arquivo pela metade fica na pasta", left)
        self.idle()
        put = self.api("POST", fetch, {"url": self.base + "dorme.py"})[0]
        status, seen, _ = self.api("POST", "/v1/jobs", {"image": "local:dorme.py"})
        busy = self.api("POST", fetch, {"url": self.base + "dorme.py"})
        self.rule((put, status, busy[0], (busy[1] or {}).get("code")) == (200, 202, 409, "SCRIPT_IN_USE"), "um script em execução não é trocado", (put, status, busy[:2]))
        with open(os.path.join(self.work, "fora.py"), "w") as f:
            f.write("print('ESCAPOU')\n")
        bad = ["local:../fora.py", "local:..\\fora.py", "local:" + self.work.replace("\\", "/") + "/fora.py", "local:.previous/pasta.py", "local:pasta.py::$DATA", "local:pasta.py.", "local:PASTA~1.PY ", "local:con.py/../fora.py"]
        got = [self.api("POST", "/v1/jobs", {"image": i})[0] for i in bad] + [self.api("POST", fetch, {"url": self.base + "ok.py", "image": i})[0] for i in bad]
        self.rule(set(got) == {400}, "nada fora da pasta roda nem é gravado", got)
        self.rule(self.api("POST", fetch, {"url": "ftp://fora.example/rpa/ok.py"})[0] == 400, "um endereço que não é http nem https não é baixado")
        for job in (self.api("GET", "/v1/jobs?state=running")[1] or {}).get("jobs", []):
            self.api("DELETE", f"/v1/jobs/{job['id']}")

    def lentos(self):
        """Conexões abertas que nunca terminam o pedido."""
        held = []
        try:
            for _ in range(self.a.conns):
                s = socket.create_connection(("127.0.0.1", self.port), 5)
                s.sendall(b"POST /v1/jobs HTTP/1.1\r\nHost: x\r\n")
                held.append(s)
        except OSError as e:
            self.say("MEDIDA", f"parou de aceitar em {len(held)} conexões: {e}")
        t = time.time()
        try:
            status = self.api("GET", "/health", timeout=10)[0]
        except OSError as e:
            status = e
        self.rule(status == 200, f"com {len(held)} conexões presas, /health responde", status)
        self.say("MEDIDA", f"/health com {len(held)} conexões presas: {(time.time() - t)*1000:.0f} ms")
        [s.close() for s in held]

    def queda(self):
        """O servidor morre de repente com tarefas rodando, várias vezes."""
        for n in range(1, self.a.crashes + 1):
            ids, kids = self.fill(1)
            self.server.kill()
            self.server.wait()
            time.sleep(2)
            left = [p for p in kids if alive(p)] if WIN else []
            t = time.time()
            self.up()
            back = time.time() - t
            ends = [self.ended(i, 30) for i in ids]
            self.rule(ids and all(e.get("reason") == "interrupted" for e in ends) and not left, f"queda {n}: volta em {back:.1f} s, {len(ids)} tarefas marcadas interrupted, nenhum processo sobra", (left, [e.get("reason") for e in ends]))
            if not WIN:
                [os.kill(p, 9) for p in kids if alive(p)]
        files = [f for _, _, fs in os.walk(self.work) for f in fs if f.endswith(".out")]
        self.rule(not files, "nenhum arquivo de saída sobra das quedas", files)
        last = self.ended(self.push("ok.py")[1]["id"])
        self.rule(last.get("exit_code") == 0, "depois das quedas, uma tarefa nova roda", last)

    def banimento(self):
        """Por último: tokens errados banem o endereço."""
        got = [self.api("GET", "/health", token="errado-" + "0" * 32)[0] for _ in range(5)]
        self.rule(got[:3] == [401] * 3 and 403 in got[3:], "três tokens errados levam ao banimento", got)
        self.rule(self.api("GET", "/health")[0] == 403, "banido, nem o token certo entra")

    PHASES = ["rajada", "repetido", "giro", "cancelar", "prazo", "processos", "log", "memoria", "hostil", "acentos", "origem", "pasta", "lentos", "queda", "banimento"]

    def run(self):
        only = [p for p in (self.a.only or "").split(",") if p] or self.PHASES
        version = subprocess.run([self.a.exe, "--version"], capture_output=True, text=True).stdout.strip()
        self.say("MEDIDA", f"{version}; {sys.platform}; {os.cpu_count()} CPUs; {self.a.slots} vagas; Python {sys.version.split()[0]}")
        try:
            self.up()
            for name in self.PHASES:
                if name not in only:
                    continue
                print(f"\n== {name}: {getattr(self, name).__doc__}", flush=True)
                self.lines.append(f"\n== {name}")
                try:
                    getattr(self, name)()
                except Exception as e:  # a fase conta como falha e as outras seguem
                    self.say("FALHA", f"{name} parou: {type(e).__name__}: {e}")
                if self.server.poll() is not None:
                    self.say("FALHA", f"o servidor caiu sozinho na fase {name}, com {self.server.returncode}")
                    self.up()
                if name != "banimento" and not self.idle(30):
                    self.say("FALHA", f"vagas presas depois da fase {name}")
            with open(os.path.join(self.work, "server.log"), errors="replace") as f:
                log = f.read()
            self.rule(self.token not in log, "o log do servidor não tem o token")
            self.rule("panicked" not in log, "nenhum panic no log do servidor")
        finally:
            if self.server and self.server.poll() is None:
                self.server.kill()
                self.server.wait()
            with open(self.a.report, "w", encoding="utf-8") as f:
                f.write("\n".join(self.lines).replace(self.token, "***") + "\n")
            if self.failed:
                print(f"\nficou para olhar: {self.work}")
            else:
                shutil.rmtree(self.work, ignore_errors=True)
        print(f"\n{self.failed} falha(s). Relatório: {os.path.abspath(self.a.report)}")
        return 1 if self.failed else 0


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--exe", required=True)
    p.add_argument("--slots", type=int, default=4)
    p.add_argument("--burst", type=int, default=200, help="pedidos ao mesmo tempo")
    p.add_argument("--churn", type=int, default=60, help="segundos de tarefas curtas")
    p.add_argument("--procs", type=int, default=100, help="processos abertos por uma tarefa")
    p.add_argument("--log-mib", type=int, default=200, dest="log_mib")
    p.add_argument("--conns", type=int, default=300, help="conexões presas")
    p.add_argument("--crashes", type=int, default=3)
    p.add_argument("--starting", type=int, help="max_starting da instância de teste (0: sem limite); sem isto, o padrão do serviço")
    p.add_argument("--only", help="fases, separadas por vírgula: " + ",".join(Bench.PHASES))
    p.add_argument("--report", default="estresse-relatorio.txt")
    a = p.parse_args()
    a.exe = os.path.abspath(a.exe)
    if a.slots < 1 or a.procs > 1000 or a.log_mib > 20000 or a.conns > 5000:
        p.error("valor fora do razoável")
    sys.exit(Bench(a).run())
