#!/usr/bin/env python3
"""Confere, em produção, se os seus servidores rodam scripts como devem.

  export PAINEL=https://painel.example.com   (no PowerShell: $env:PAINEL = "...")
  export RUN_KEY=...                         (uma chave de scripts)
  python3 conferir.py

Passa pelo mesmo caminho do seu sistema: POST /api/run, com a chave. Em cada
servidor com a etiqueta `scripts`, Linux ou Windows, roda os scripts desta
pasta do repositório, que só imprimem, esperam ou falham de propósito. Não
precisa de nada além do Python 3.8.

  --onde br,linux     só os servidores que têm tudo isso (nome, sistema ou etiqueta)
  --site URL          testa também se esse site responde a partir de cada um
  --aviso URL         testa também o aviso: chegam dois POSTs nesse endereço
  --scripts URL       outra pasta com estes scripts (o seu fork, por exemplo)
  --espera SEGUNDOS   quanto esperar por uma vaga (60)

Termina com 0 se tudo deu certo, 1 se algo falhou, 2 se faltou testar algum
servidor (sem vaga) ou não havia o que testar.
"""

import argparse
import json
import os
import random
import re
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor

PASTA = "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/scripts"
OK, FALHOU, SEM_VAGA = "OK", "FALHOU", "SEM VAGA"


class SemVaga(Exception):
    pass


class Falhou(Exception):
    pass


def pedir(metodo, caminho, corpo=None):
    """Uma chamada ao painel: o código, os segundos de Retry-After e o JSON."""
    pedido = urllib.request.Request(
        PAINEL + caminho,
        method=metodo,
        data=None if corpo is None else json.dumps(corpo).encode(),
        headers={"Authorization": "Bearer " + CHAVE, "Content-Type": "application/json", "User-Agent": "conferir.py"},
    )
    try:
        resposta = urllib.request.urlopen(pedido, timeout=60)
    except urllib.error.HTTPError as erro:
        resposta = erro
    except OSError as erro:
        raise Falhou(f"o painel não respondeu: {getattr(erro, 'reason', erro)}")
    with resposta:
        texto = resposta.read()
        try:
            dados = json.loads(texto)
        except ValueError:
            raise Falhou(f"{PAINEL} respondeu {resposta.status}, e não é a resposta do painel")
        return resposta.status, resposta.headers.get("Retry-After"), dados


def enviar(servidor, script, espera, **campos):
    """Manda um script para um servidor. Sem vaga, espera e manda o mesmo pedido."""
    corpo = {"script_url": f"{ARGS.scripts}/{script}", "where": servidor, "timeout": 120, "memory": "128m", **campos}
    limite = time.monotonic() + espera
    while True:
        codigo, depois, dados = pedir("POST", "/api/run", corpo)
        if codigo in (200, 202):
            return codigo, dados
        motivo = "; ".join(s["why"] for s in dados.get("servers", [])) or dados.get("error", str(codigo))
        if depois is None:
            raise Falhou(motivo)
        if time.monotonic() + int(depois) > limite:
            raise SemVaga(motivo)
        time.sleep(int(depois) + random.random())


def terminar(rodada, espera=300):
    """Espera terminar. Um painel anterior ao 0.4.12 responde na hora: daí a pausa."""
    limite = time.monotonic() + espera
    while time.monotonic() < limite:
        começo = time.monotonic()
        codigo, depois, dados = pedir("GET", f"/api/run/{rodada['id']}?wait=20")
        if codigo == 200 and dados["status"] != "running":
            return dados
        if codigo != 200 and depois is None:
            raise Falhou(dados.get("error", str(codigo)))
        if time.monotonic() - começo < 2:
            time.sleep(2)
    raise Falhou(f"não terminou em {espera} segundos")


def esperado(dados, **valores):
    for campo, valor in valores.items():
        if dados.get(campo) != valor:
            fim = " / ".join((dados.get("output") or "").strip().splitlines()[-2:])
            raise Falhou(f"{campo} veio {dados.get(campo)}, e não {valor}. {fim}".strip())
    return dados


def testes(servidor, nome):
    """Os testes de um servidor, um por vez: cada um devolve o que mostrar."""

    def chave(teste):
        return re.sub(r"[^A-Za-z0-9._-]", "-", f"conferir-{RODADA}-{teste}-{nome}")[:120]

    def ola():
        texto = "ação 1"
        # O primeiro num Windows prepara as bibliotecas: até uns minutos.
        _, rodada = enviar(nome, "ola.py", ARGS.espera, env={"TESTE": texto}, job_key=chave("ola"), timeout=600)
        fim = esperado(terminar(rodada, 660), status="done")
        diz = json.loads(fim["output"].strip().splitlines()[-1])
        if diz["teste"] != texto:
            raise Falhou(f"a variável chegou como {diz['teste']!r}")
        if (diz["sistema"] == "Windows") != (servidor.get("os") == "windows"):
            raise Falhou(f"rodou em {diz['sistema']}, e o painel diz {servidor.get('os')}")
        return f"{diz['sistema']} {diz['processador']}, Python {diz['python']}, {fim['seconds']} s"

    def repetir():
        codigo, dados = enviar(nome, "ola.py", ARGS.espera, env={"TESTE": "de novo"}, job_key=chave("ola"))
        if codigo != 200 or not dados.get("already"):
            raise Falhou("o mesmo job_key rodou outra vez")
        return "o mesmo job_key não rodou de novo"

    def erro():
        _, rodada = enviar(nome, "erro.py", ARGS.espera, job_key=chave("erro"))
        esperado(terminar(rodada), status="failed", exit_code=3)
        return "a falha apareceu como falha"

    def limite():
        _, rodada = enviar(nome, "demora.py", ARGS.espera, job_key=chave("limite"), timeout=5)
        fim = esperado(terminar(rodada), status="failed", reason="timeout_kill")
        return f"parado pelo limite de 5 s, em {fim['seconds']} s"

    def cancelar():
        _, rodada = enviar(nome, "demora.py", ARGS.espera, job_key=chave("cancelar"))
        for _ in range(60):
            _, _, dados = pedir("GET", f"/api/run/{rodada['id']}")
            if dados.get("output") or dados.get("status") != "running":
                break
            time.sleep(1)
        pedir("DELETE", f"/api/run/{rodada['id']}")
        esperado(terminar(rodada), status="failed", reason="launcher_kill")
        return "cancelado"

    def site():
        _, rodada = enviar(nome, "site.py", ARGS.espera, env={"SITE": ARGS.site}, job_key=chave("site"))
        fim = terminar(rodada)
        try:
            diz = json.loads(fim["output"].strip().splitlines()[-1])
        except (ValueError, IndexError):
            diz = {}
        if not diz.get("respondeu"):
            raise Falhou(f"o site não respondeu: {diz.get('motivo') or fim.get('reason')}")
        if diz["codigo"] >= 400:
            raise Falhou(f"o site respondeu {diz['codigo']}")
        return f"o site respondeu {diz['codigo']} em {diz['segundos']} s"

    def aviso():
        _, rodada = enviar(nome, "aviso.py", ARGS.espera, job_key=chave("aviso"), callback_url=ARGS.aviso)
        esperado(terminar(rodada), status="done")
        return f"confira se chegaram dois: job_key {chave('aviso')}"

    lista = [("rodar", ola), ("não repetir", repetir), ("falha", erro), ("limite de tempo", limite), ("cancelar", cancelar)]
    if ARGS.site:
        lista.append(("site", site))
    if ARGS.aviso:
        lista.append(("aviso", aviso))
    return lista


def conferir(servidor):
    nome, linhas = servidor["server"], []
    # O que impede de vez: versão antiga, scripts desligados.
    if "os" not in servidor:
        return nome, [("rodar", FALHOU, servidor.get("why", "não respondeu"))]
    for titulo, teste in testes(servidor, nome):
        try:
            linhas.append((titulo, OK, teste()))
        except SemVaga as motivo:
            linhas.append((titulo, SEM_VAGA, str(motivo)))
            break
        except Falhou as motivo:
            linhas.append((titulo, FALHOU, str(motivo)))
            if titulo == "rodar":
                break
        except Exception as motivo:  # uma resposta que não é a de sempre
            linhas.append((titulo, FALHOU, f"{type(motivo).__name__}: {motivo}"))
            if titulo == "rodar":
                break
    return nome, linhas


def serve(servidor, pedido):
    tem = {servidor["server"], servidor.get("name", ""), servidor.get("os", ""), servidor.get("arch", ""), *servidor["labels"]}
    return all(p.strip().lower() in {t.lower() for t in tem} for p in pedido.split(",") if p.strip())


def main():
    codigo, _, dados = pedir("GET", "/api/run/servers")
    if codigo != 200:
        print(f"o painel recusou a chave ({codigo}): {dados.get('error', '')}")
        return 1
    servidores = [s for s in dados["servers"] if serve(s, ARGS.onde)]
    if not servidores:
        print("Nenhum servidor para testar: escreva a etiqueta `scripts` em Editar servidor, ou reveja o --onde.")
        return 2
    print(f"{len(servidores)} servidor(es). Pode levar alguns minutos.\n", flush=True)
    tudo = []
    with ThreadPoolExecutor(min(len(servidores), 16)) as fila:
        for nome, linhas in fila.map(conferir, servidores):
            print(nome)
            for titulo, resultado, texto in linhas:
                print(f"  {resultado:<9} {titulo:<16} {texto}")
                tudo.append(resultado)
            print(flush=True)
    soma = ", ".join(f"{tudo.count(r)} {r}" for r in (OK, FALHOU, SEM_VAGA) if r in tudo)
    print(soma)
    return 1 if FALHOU in tudo else 2 if SEM_VAGA in tudo else 0


if __name__ == "__main__":
    for saida in (sys.stdout, sys.stderr):
        saida.reconfigure(encoding="utf-8", errors="replace")
    leitor = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    leitor.add_argument("--onde", default="")
    leitor.add_argument("--site", default="")
    leitor.add_argument("--aviso", default="")
    leitor.add_argument("--scripts", default=PASTA)
    leitor.add_argument("--espera", type=int, default=60)
    ARGS = leitor.parse_args()
    ARGS.scripts = ARGS.scripts.rstrip("/")
    PAINEL, CHAVE = os.environ.get("PAINEL", "").rstrip("/"), os.environ.get("RUN_KEY", "")
    if not PAINEL or not CHAVE:
        sys.exit("faltam as variáveis PAINEL e RUN_KEY: veja o começo deste arquivo")
    RODADA = time.strftime("%m%d-%H%M%S")
    try:
        sys.exit(main())
    except Falhou as motivo:
        sys.exit(str(motivo))
