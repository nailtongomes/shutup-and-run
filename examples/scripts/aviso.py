"""Manda um resultado de mentira ao callback_url do pedido.

O servidor manda o aviso dele depois, no mesmo endereço, com `status`,
`exit_code` e `run`. O deste script tem `resultado`.
"""

import os
import sys

import httpx

try:
    resposta = httpx.post(
        os.environ["CALLBACK_URL"],
        json={"resultado": "teste", "job_key": os.environ.get("JOB_KEY", "")},
        timeout=20,
    )
except httpx.HTTPError as erro:
    # Sem o endereço: ele costuma ter uma senha.
    sys.exit(f"o endereço do aviso não respondeu: {type(erro).__name__}")
print("o endereço respondeu", resposta.status_code)
sys.exit(0 if resposta.is_success else 1)
