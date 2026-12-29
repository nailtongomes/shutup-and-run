"""Diz onde rodou. Não grava nada e não acessa a rede.

Uma linha de JSON: o sistema, o processador, o Python, se as bibliotecas
estão ali e o que chegou na variável TESTE.
"""

import json
import os
import platform

import bs4
import httpx
import requests

print(json.dumps({
    "sistema": platform.system(),
    "processador": platform.machine(),
    "python": platform.python_version(),
    "maquina": platform.node(),
    "bibliotecas": {"httpx": httpx.__version__, "requests": requests.__version__, "beautifulsoup4": bs4.__version__},
    "teste": os.environ.get("TESTE", ""),
    "job_key": os.environ.get("JOB_KEY", ""),
}, ensure_ascii=False))
