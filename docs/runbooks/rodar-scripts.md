# Rodar scripts curtos na sua frota

[Todos os runbooks](README.md) · [Referência](../MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410) (em inglês)

**Quando usar:** um sistema seu, um notebook ou uma IA precisa rodar um script pequeno de Python (uma consulta, uma captura com `requests` ou `httpx`) num dos seus servidores, em qualquer um que tenha vaga. Por exemplo, o sistema está num datacenter e o site só responde a servidores no Brasil.

Você manda o endereço do script, ou o texto dele. O painel escolhe o servidor e responde na hora com um `id`. O script já encontra `httpx`, `requests` e `beautifulsoup4`.

**Não é para:** navegador (use a imagem do seu robô, em [Publicar um robô](robo.md)), tarefa que volta sozinha (use uma repetição) ou script de mais de 1 hora.

## Preparar, uma vez

1. [Atualize](atualizar.md) o painel e os servidores para a 0.4.10 ou mais nova.
2. No painel, em cada servidor que vai receber: **Editar servidor**, **Etiquetas**, escreva `scripts` e salve. Outras palavras ajudam a escolher depois: `scripts, br, casa`. As etiquetas aparecem como chips no cartão do servidor: `scripts` e `sandbox` têm cor própria, e a borda fica tracejada quando o servidor não roda scripts agora.
3. Em **Links de clientes e acessos**, **Chaves para scripts curtos**, dê o nome do sistema e clique em **Criar chave de scripts**. Copie a chave: ela aparece uma vez.

Faça uma chave para cada sistema. Assim você troca ou encerra uma sem mexer nas outras. **Quem tem a chave roda código nos servidores com a etiqueta:** guarde como uma senha.

**Confira:** clique em **Copiar um curl de teste** e cole num terminal. A resposta tem `"ok":true` e o nome do servidor. Para testar todos os servidores de uma vez, Linux e Windows, use o [conferir.py](testar-e-integrar.md#testar-em-produção).

## Mandar um script

```bash
curl -sS https://painel.example.com/api/run \
  -H "Authorization: Bearer $RUN_KEY" -H 'Content-Type: application/json' \
  -d '{"script_url": "https://gist.github.com/voce/0123abcd", "env": {"PROCESSO": "123"}}'
```

```json
{"ok": true, "id": "5f0c...-1a2b3c4d", "server": "sp-1", "job_key": "9a8b7c6d5e4f3a2b"}
```

O script lê o que precisa de `os.environ`. O que ele imprime aparece em [Saber como terminou](#saber-como-terminou).

**Para ser avisado no fim**, mande `callback_url`. O painel não precisa ser consultado: quando o script termina, o servidor manda um `POST` com o resultado (`status`, `exit_code`, `reason`), mesmo que ele tenha falhado. O script também encontra esse endereço em `CALLBACK_URL` e pode mandar o que achou:

```python
import os, httpx
httpx.post(os.environ["CALLBACK_URL"], json={"processo": os.environ["PROCESSO"], "achou": 3})
```

Nesse caso chegam dois avisos: o do script, com o que você escreveu, e o do servidor, que tem `status` e `exit_code`. No do servidor, `run` traz o `id` e o `job_key` que você conhece (0.4.12). O script encontra o `job_key` em `JOB_KEY`.

O passo a passo para um sistema está em [Integrar o seu sistema](testar-e-integrar.md#integrar-o-seu-sistema).

| Campo | O que é | Se faltar |
|---|---|---|
| `script_url` | O endereço do script. Vale a página de um gist ou de um arquivo no GitHub, desde que seja público. Com `#sha256=...` no fim, só roda se o conteúdo for aquele. | |
| `code` | No lugar do endereço, o texto do script, até 16 KB. | |
| `env` | As variáveis do script. | vazio |
| `where` | Onde pode rodar: o nome de um servidor, `linux`, `windows`, `arm`, `amd64` ou uma etiqueta. Com vírgula, todas têm de valer: `br, linux`. | qualquer um |
| `timeout` | Segundos até ele ser parado, no máximo 3600. | 900 |
| `memory` | De `64m` a `2g`. | `512m` |
| `job_key` | Um nome seu para esta execução. Repetido em até 24 horas, devolve como foi a execução, com o que ela imprimiu, em vez de rodar outra vez. | um nome novo |
| `callback_url` | Um endereço que recebe um `POST` quando ele termina. | nenhum |

| Resposta | O que quer dizer | O que fazer |
|---|---|---|
| `202` | Aceito, com o servidor e o `id` | Seguir em frente |
| `200` | Esse `job_key` já foi aceito antes: vem com `already`, `status` e `output` | Nada: é a mesma execução |
| `429` ou `503`, com `Retry-After` | Sem vaga agora, limite por hora, ou o servidor não confirmou | Esperar esses segundos e mandar **o mesmo pedido**, com o mesmo `job_key` |
| `409` `NO_SERVER` | Nenhum servidor atende: falta a etiqueta, o `where` não combina ou a versão é antiga | Ler `servers`, que diz o motivo de cada um |
| `400` | Pedido errado | Ler `error` |
| `401` | Chave errada ou revogada | Criar ou girar a chave |

Não há fila: quem pediu espera e tenta de novo. Num servidor com duas vagas ou mais, uma fica sempre livre para os seus robôs.

## Uma lista com threads

Para o notebook ou um script no seu PC. As threads só esperam: quem trabalha são os servidores.

```python
import os, random, time
from concurrent.futures import ThreadPoolExecutor
import requests

PAINEL = "https://painel.example.com"
CHAVE = {"Authorization": "Bearer " + os.environ["RUN_KEY"]}


def pedir(metodo, caminho, corpo=None):
    """Espera quando não há vaga e manda de novo o mesmo pedido."""
    while True:
        try:
            r = requests.request(metodo, PAINEL + caminho, json=corpo, headers=CHAVE, timeout=60)
        except (requests.ConnectionError, requests.Timeout):
            time.sleep(5)
            continue
        if "Retry-After" not in r.headers:
            return r.json()
        time.sleep(int(r.headers["Retry-After"]) + random.random() * 3)


def rodar(script, env, nome):
    """Manda, espera terminar e devolve como foi."""
    run = pedir("POST", "/api/run", {"script_url": script, "env": env, "job_key": nome})
    while run.get("ok") and run.get("status") not in ("done", "failed"):
        time.sleep(1)
        run = pedir("GET", "/api/run/" + run["id"] + "?wait=25")
    return run


processos = ["111", "222", "333"]
with ThreadPoolExecutor(20) as pool:
    for run in pool.map(lambda p: rodar("https://gist.github.com/voce/0123abcd", {"PROCESSO": p}, f"captura-{p}"), processos):
        print(run.get("server"), run.get("status"), run.get("output") or run.get("error"))
```

Se você não precisa do resultado aqui, troque `rodar` por um só `pedir("POST", ...)`: ele volta assim que há vaga.

Rodou a célula duas vezes? Com o mesmo `job_key`, nada roda de novo por 24 horas. Para rodar outra vez, mude o nome: `f"captura-{p}-tarde"`. O painel lembra disso mesmo se reiniciar (0.4.12).

## Saber como terminou

```bash
curl -sS https://painel.example.com/api/run/ID -H "Authorization: Bearer $RUN_KEY"
```

`status` é `running`, `done` ou `failed`. Vêm também `exit_code`, `reason`, `seconds` e as últimas linhas do que ele imprimiu, em `output`. Com `?output=all`, vem tudo, até 256 KB. Com `?wait=25`, a resposta espera o script terminar, por até 25 segundos (0.4.12). `DELETE` no mesmo endereço cancela. `GET /api/run/servers` mostra os servidores e quantos scripts cabem agora.

| `failed` com | O que houve |
|---|---|
| `exit_code` 1 | Um erro no script: leia `output` |
| `exit_code` 78 | O script não pôde ser baixado: `output` diz por quê |
| `reason` `timeout_kill` | Passou do `timeout` |
| `out_of_memory` `true` | Passou do `memory` |
| `reason` `launcher_kill` | Foi cancelado |

A chave só vê as execuções dela.

## Pela IA (MCP)

A mesma chave serve no `https://painel.example.com/mcp`. **Copiar comando do Claude Code** dá a linha pronta. A IA ganha `run_script`, `run_servers`, `run_status`, `run_cancel` e `find_docs`, que diz onde cada coisa está escrita, e não vê mais nada do painel.

Peça, por exemplo: "Roda este script num servidor do Brasil e me diz o que ele achou".

Para um agente que também consulta o painel, veja o [agente de operações](agente-de-operacoes.md): ele usa a etiqueta `sandbox`, não a `scripts`.

A IA escreve e roda código nas suas máquinas. Prefira um aplicativo que pergunte antes de cada ação.

## Windows e ARM

- **ARM:** nada a fazer. A imagem existe para os dois tipos de processador e o servidor pega a dele. O sistema e o processador aparecem sozinhos.
- **Windows:** precisa ter Python 3.10 ou mais novo. O primeiro script demora mais, cerca de um minuto, porque as bibliotecas são instaladas numa pasta à parte, sem mexer no Python da máquina.
- **No Windows não há contêiner:** o script roda como o usuário do servidor e enxerga os arquivos dele. Ponha a etiqueta `scripts` só numa VM onde isso não seja problema.
- **No Linux** ele roda num contêiner limpo, sem acesso à máquina, mas com a rede dela.

## Se falhar

| O que aparece | O que fazer |
|---|---|
| `NO_SERVER` e "older than 0.4.10" | Atualize o servidor |
| `NO_SERVER` e "quick_scripts is off" | O servidor recusa scripts curtos por escolha, ou é um Windows sem Python. Na máquina: `sudo shutup-and-run config set quick_scripts true --apply` |
| `NO_ROOM` o tempo todo | Veja no painel se o servidor está pausado, cheio ou sem memória. `servers` diz o motivo |
| `HOURLY_LIMIT` | Aumente **Execuções por hora** na linha da chave |
| `ModuleNotFoundError` em `output` | Só há `httpx`, `requests` e `beautifulsoup4`. Para outra biblioteca, faça uma imagem sua |
| `is a web page, not a script` | O endereço é de uma página. Use o do arquivo (**Raw**) |

**Vazou a chave?** **Girar** faz outra e a antiga para na hora. **Tirar um servidor:** apague a etiqueta dele. **Fechar de vez, até para quem tem o token do servidor:** na máquina, `sudo shutup-and-run config set quick_scripts false --apply`.
