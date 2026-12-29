#!/usr/bin/env python3
"""Como o seu sistema manda rodar um script nos seus servidores e recebe o fim.

Copie o que servir. Só usa o Python 3.8, sem bibliotecas. Para ver funcionando:

  export PAINEL=https://painel.example.com   (no PowerShell: $env:PAINEL = "...")
  export RUN_KEY=...                         (uma chave de scripts)
  export AVISO=https://seu-sistema.example.com/fim/UMA-SENHA-LONGA   (opcional)
  python3 integrar.py

Com AVISO, ele escuta na PORTA (8099) e espera o aviso nesse caminho: o seu
proxy leva o endereço público até ali. Sem AVISO, só consulta.

Três regras, seguidas aqui:
  1. Um `job_key` seu para cada trabalho. Na dúvida, mande o mesmo pedido de
     novo: com o mesmo `job_key`, nada roda duas vezes em 24 horas.
  2. O aviso pode chegar duas vezes, ou não chegar: guarde o que já tratou e
     tenha um prazo, depois do qual você pergunta.
  3. Quem sabe o endereço do aviso pode mandar um falso: ponha nele uma senha.
"""

import hmac
import http.server
import json
import os
import queue
import random
import sys
import threading
import time
import urllib.error
import urllib.request

PAINEL = os.environ.get("PAINEL", "").rstrip("/")
CHAVE = os.environ.get("RUN_KEY", "")


class Recusado(Exception):
    """Mandar de novo não adianta: leia o motivo."""


def pedir(metodo, caminho, corpo=None, prazo=600):
    """Chama o painel. Sem vaga, sem rede ou na dúvida, espera e repete o MESMO pedido."""
    limite = time.monotonic() + prazo
    while True:
        pedido = urllib.request.Request(
            PAINEL + caminho,
            method=metodo,
            data=None if corpo is None else json.dumps(corpo).encode(),
            headers={"Authorization": "Bearer " + CHAVE, "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(pedido, timeout=60) as resposta:
                return json.load(resposta)
        except urllib.error.HTTPError as erro:
            espera = erro.headers.get("Retry-After")
            motivo = erro.read(2000).decode("utf-8", "replace")
            # 502 e 504 são do seu proxy: o painel pode ter recebido.
            if espera is None and erro.code not in (502, 504):
                raise Recusado(f"{erro.code}: {motivo}")
        except OSError as erro:
            espera, motivo = None, str(erro)
        espera = int(espera or 5) + random.random() * 2
        if time.monotonic() + espera > limite:
            raise TimeoutError(f"o painel não aceitou em {prazo} s: {motivo}")
        time.sleep(espera)


def enviar(script_url, job_key, env=None, onde="", aviso=None, timeout=900):
    """Manda rodar. Volta assim que um servidor aceita, com `id` e `server`."""
    corpo = {"script_url": script_url, "job_key": job_key, "env": env or {}, "timeout": timeout}
    if onde:
        corpo["where"] = onde
    if aviso:
        corpo["callback_url"] = aviso
    return pedir("POST", "/api/run", corpo)


def resultado(run_id, prazo):
    """Pergunta até terminar: `status` é `done` ou `failed`, e `output` é o que ele imprimiu."""
    limite = time.monotonic() + prazo
    while True:
        # A resposta vem quando ele termina, ou em 25 segundos.
        dados = pedir("GET", f"/api/run/{run_id}?wait=25&output=all")
        if dados["status"] != "running" or time.monotonic() > limite:
            return dados
        time.sleep(1)


class Avisos(http.server.BaseHTTPRequestHandler):
    """Recebe os avisos. Responde na hora e deixa o trabalho para a fila."""

    caminho, fila = "", queue.Queue()

    def do_POST(self):
        if not hmac.compare_digest(self.path.encode(), self.caminho.encode()):
            return self.send_error(404)
        corpo = self.rfile.read(min(int(self.headers.get("Content-Length") or 0), 1_000_000))
        self.send_response(204)
        self.end_headers()
        try:
            aviso = json.loads(corpo)
        except ValueError:
            return
        # O do servidor tem `run`, com o id e o job_key que você conhece. O
        # que o próprio script mandar tem o que ele escrever.
        if isinstance(aviso, dict) and "run" in aviso:
            self.fila.put(aviso)

    def log_message(self, *_):
        pass  # o caminho tem a senha


def esperar_aviso(job_key, prazo):
    """O aviso do servidor para esse `job_key`, ou None se o prazo passar."""
    limite = time.monotonic() + prazo
    while time.monotonic() < limite:
        try:
            aviso = Avisos.fila.get(timeout=max(0.1, limite - time.monotonic()))
        except queue.Empty:
            return None
        if aviso["run"]["job_key"] == job_key:
            return aviso
    return None


def main():
    aviso = os.environ.get("AVISO")
    if aviso:
        Avisos.caminho = "/" + aviso.split("://", 1)[-1].partition("/")[2]
        servidor = http.server.ThreadingHTTPServer(("0.0.0.0", int(os.environ.get("PORTA", "8099"))), Avisos)
        threading.Thread(target=servidor.serve_forever, daemon=True).start()

    # O número do trabalho no SEU sistema, para mandar de novo sem medo.
    job_key = f"exemplo-{int(time.time())}"
    script = os.environ.get(
        "SCRIPT", "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/scripts/ola.py"
    )
    rodada = enviar(script, job_key, env={"TESTE": "olá"}, onde=os.environ.get("ONDE", ""), aviso=aviso)
    print("aceito por", rodada["server"], rodada["id"])

    if aviso:
        chegou = esperar_aviso(job_key, prazo=60)
        print("o aviso chegou" if chegou else "o aviso não chegou: vou perguntar", flush=True)
    fim = resultado(rodada["id"], prazo=960)
    print(fim["status"], fim["exit_code"], fim["output"].strip())


if __name__ == "__main__":
    # No Windows, a saída mandada para um arquivo perderia os acentos.
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if not PAINEL or not CHAVE:
        raise SystemExit("faltam as variáveis PAINEL e RUN_KEY: veja o começo deste arquivo")
    main()
