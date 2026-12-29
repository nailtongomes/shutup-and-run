"""Diz se um site responde a partir deste servidor: um GET, sem gravar nada.

SITE   o endereço. Termina com erro se ele não responder ou responder 400 ou mais.
"""

import json
import os
import sys
import time

import httpx

começo = time.monotonic()
try:
    resposta = httpx.get(os.environ["SITE"], timeout=20, follow_redirects=True)
except httpx.HTTPError as erro:
    print(json.dumps({"respondeu": False, "motivo": type(erro).__name__}))
    sys.exit(1)
print(json.dumps({
    "respondeu": True,
    "codigo": resposta.status_code,
    "bytes": len(resposta.content),
    "segundos": round(time.monotonic() - começo, 2),
}))
sys.exit(1 if resposta.status_code >= 400 else 0)
