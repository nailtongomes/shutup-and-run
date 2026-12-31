# A API em resumo

[English](API.md) · [Toda a documentação](README.pt-BR.md)

O que um orquestrador precisa para enviar uma tarefa ou responder um poll. O contrato completo, com JSON Schemas, todos os códigos de status e o callback, é o [INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md); as rotas de um servidor, com exemplos em curl, estão no [SERVER.md](SERVER.md).

## Rotas

Toda rota exige `Authorization: Bearer <token>`. A única exceção é a página local.

| Rota | |
| --- | --- |
| `POST /v1/jobs` | Inicia um job. `202` aceito, `200` esta `job_key` já está aqui, `429` cheio, `503` em drenagem ou com pouca memória ou disco, `400` inválido ou acima dos limites da máquina, `403` imagem não permitida. |
| `GET /v1/jobs/{id}` | Status, código de saída, motivo. `?logs=true` acrescenta as últimas linhas de log; `?logs=all` (0.4.11), tudo o que foi guardado, até 256 KiB. |
| `DELETE /v1/jobs/{id}` | Cancela: SIGTERM, e SIGKILL 10 segundos depois. |
| `GET /v1/jobs?state=running` | O que roda agora. `?state=ended&limit=20`: o que terminou por último. |
| `GET /health` | `{"status":"ok","version":"0.3.13","draining":false,"slots_total":2,"slots_used":1,"slots_free":1}` |
| `GET /metrics` | Texto Prometheus. |
| `POST /v1/drain` | `{"draining": true}` recusa jobs novos e deixa os que estão rodando terminarem; `false` volta a aceitar. `{"draining": true, "for_secs": 3600}` (0.4.8, de 60 a 604800) volta sozinho. |
| `POST /v1/images/pull` | Prepara uma imagem. `GET /v1/images/pull?image=NOME` diz se está pronta. |

Num servidor (`resource_profile = "server"`), também:

| Rota | |
| --- | --- |
| `GET /v1/repeats` | As tarefas que voltam sozinhas ou em horários marcados. |
| `POST /v1/repeats/{id}/run`, `PATCH`, `DELETE /v1/repeats/{id}` | Inicia agora, muda sem parar, encerra. |
| `GET /v1/repeats/{id}/request` | O pedido inteiro de uma, com os segredos, para criá-la em outro servidor (0.4.14). |
| `POST /v1/maintenance/cleanup` | Limpa imagens, containers e logs agora, mesmo com tarefas rodando; num servidor Windows, também os temporários antigos. |
| `GET /v1/files` | 1.1.0, com `robot_files` ligado: a pasta de cada robô, o tamanho, a última execução e o limite. `GET` e `PUT /v1/files/settings` (1.3.0) leem e mudam `{"on":true,"max":"100g","days":60}`, ligado ou não, e vale na hora. `/v1/files/list?robot=NOME&path=` lista uma, `GET` e `PUT /v1/files/file` baixam e enviam um arquivo (até 100 MiB no envio), `DELETE /v1/files?robot=NOME&path=` apaga; `shared=true` no lugar de `robot` é a pasta comum. 1.8.0: `GET /v1/files/zip?robot=NOME&path=` é uma pasta em um zip só, e o que foi apagado fica guardado 7 dias, em `deleted` da primeira resposta: `POST /v1/files/deleted/{id}` traz de volta, `DELETE` apaga de vez. 1.9.0: `PUT /v1/files/sent/{id}?name=&until=` guarda um arquivo para compartilhar, fora do alcance e do limite dos robôs, até aquela hora (no máximo 31 dias); `GET` entrega, `POST` com `{"until":...}` guarda por mais tempo, `DELETE` apaga. Quem chama cria o id: de 16 a 64 dígitos hexadecimais. |
| `GET /v1/permissions`, `PUT` | 1.4.0, de um servidor. O que ele permite: `allowlist` e, no Windows, `remote_restart` e `desktop_view`. Uma mudança é `{"add":["ghcr.io/voce/worker"],"remove":[]}` e vale na hora. |
| `GET /v1/apps`, `POST` | 1.5.0, os [micro apps](SERVER.md#micro-apps-150) de um servidor Linux. Um novo é `{"name":"pdf","image":"ghcr.io/voce/pdf:1.0"}`, com resposta `202` enquanto ele inicia. `GET`, `PATCH` e `DELETE /v1/apps/{name}`, `POST .../start`, `/stop`, `/restart`, `/back` (1.8.0, à versão anterior), `GET .../log` e `/data` (um zip). O que foi removido fica guardado 7 dias (1.7.0): `POST /v1/removed-apps/{id}` traz de volta, `DELETE` apaga de vez. `POST /v1/app-code` (1.6.0) recebe [o código de um app](SERVER.md#an-app-from-its-code-160), um `.tar.gz` de até 25 MiB, e responde o `id` a mandar como `"code":{"id":"..."}` no lugar de `image`. |
| `GET /v1/diagnostics`, `GET /v1/admin/checks` | A própria máquina; a capacidade e as limpezas da semana. |
| `POST /v1/upgrade` | Atualiza o servidor para a versão mais nova, sem tarefa rodando. |

## Uma tarefa

O mesmo JSON num push, numa resposta de poll e num manifesto:

```json
{
  "image": "ghcr.io/you/worker:1.4.2",
  "job_key": "order-1001",
  "env": {"JOB_NAME": "example"},
  "command": ["python", "main.py"],
  "timeout_secs": 3600,
  "cpu": 1,
  "memory": "1.2g",
  "shm": "1g",
  "callback_url": "https://n8n.example/webhook/done"
}
```

Só `image` é obrigatório. Um job pode pedir menos que o `max_job_memory` da máquina (aqui `1.2g`, abaixo do 1,5 GiB de um PC compartilhado) e recebe o que pediu; um que pede mais é recusado, nunca cortado. Escreva o tamanho com a unidade: `"2g"`, `"1.7g"` (`"1,7g"` também, 0.4.13) ou `"512m"`; `"2"` são 2 bytes, e é recusado. Campos desconhecidos são recusados. `job_key` torna um retry seguro naquela máquina: a mesma chave devolve o mesmo job, com as últimas linhas que ele imprimiu (0.4.11), e não inicia nada. `reason` no resultado é `exited`, `timeout_kill`, `start_failed`, `interrupted` (a máquina, o WSL, o Docker ou o worker parou com o job em andamento; ele não roda de novo) ou `launcher_kill` (cancelado).

**Um job** é um container. `202` quer dizer que a máquina aceitou e reservou um slot; a imagem é baixada depois, com 30 minutos no máximo para o download, e o timeout conta a partir do início do container. Uma imagem pedida pelo digest (`repo@sha256:...`) que já está na máquina não é pedida de novo ao registro. Quando termina, sozinho, pelo timeout, ou porque não conseguiu iniciar, o resultado vai por POST para a `callback_url` da tarefa.

## Pull

Com `poll_url` definida, a máquina faz POST nela a cada `poll_interval_secs` (30 segundos, e nunca menos), só quando tem um slot livre, não está pausada e não está com pouca memória ou disco:

```json
{"worker": "DESK-07", "os": "windows", "arch": "x86_64", "version": "0.2.18", "max_slots": 1, "free_slots": 1, "cpus": 4, "memory_bytes": 3435973836}
```

A resposta é nada (`204`), uma tarefa, `{"task": {...}}`, ou `{"manifest_url": "https://..."}`, que é buscado uma vez e precisa ser uma tarefa. `401` ou `403` quer dizer "ainda não aprovada": o worker não inicia nada e continua perguntando, espaçando até cinco minutos. O servidor decide quais máquinas recebem trabalho; o token do worker é a identidade dele.

Limites de cada campo, todos os códigos de status, o callback, idempotência, e o que não é garantido: [docs/INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md).

A vida de uma tarefa no modo pull, o jeito do Windows:

```mermaid
sequenceDiagram
    participant O as Seu orquestrador
    participant W as shutup-and-run no PC
    participant D as Docker
    W->>O: POST poll_url: quem sou, vagas livres, CPUs, memória
    O-->>W: uma tarefa: imagem, env, timeout, callback_url, job_key
    Note over W: allowlist, vaga livre, memória e disco,<br/>o consentimento do dono num PC pequeno
    W->>D: inicia o container, com limite de CPU e memória
    D-->>W: ele termina, ou é morto no tempo limite
    Note over W: guarda os últimos 256 KiB que ele imprimiu, 7 dias
    W->>O: POST callback_url: status, código de saída, job_key
```

No modo push os dois primeiros passos são um `POST /v1/jobs` do seu orquestrador para o worker, respondido com `202`.

## `status.json`

Ele tem os mesmos fatos da página local, para um script que não deve chamar HTTP: `state` (`idle`, `active`, `draining`, `failed`, `stopped`), `slots_total`, `slots_used`, `job_ids`, `pulling` (as tarefas ainda baixando a imagem: `id`, `done_bytes`, `total_bytes`; até 30 segundos de atraso), `last_job_at`, `last_error`, `poll_error`, `waiting_for`, `paused_until` (o fim de uma pausa por um tempo), `cleanup` (a última passada diária pelas imagens que nenhuma tarefa usou em 30 dias: `at`, `images`, `freed_bytes`), `memory` (`short_of`, `to_free_bytes`, `waiting_since`, `waited_today_secs`, `waited_week_secs`, `short_hours`, `suggested_lend_hours`; nunca nomes de programas), `lending` (`lend_hours`, a hora no relógio dela, a espera que houver agora, `resumes_at` quando abre a próxima janela de `lend_hours`, `battery_percent` enquanto na bateria, `metered_network` no Windows), `callbacks` (jobs interrompidos, callbacks pendentes e desistidos), `limits`, `config_warning`, `version`, `pid`, `started_at`, `updated_at`. Linux: ao lado do arquivo de histórico, `/var/lib/shutup-and-run/status.json`, só root. Windows: `C:\ProgramData\shutup-and-run\status.json`, legível pelo usuário. Se `updated_at` tem mais de 60 segundos, o worker morreu. `shutup-and-run status --json` lê para você; `shutup-and-run status` mostra o mesmo em poucas linhas, cada uma só quando tem algo a dizer (um download, uma pausa com fim, `lend_hours`, uma espera, a bateria, memória a liberar, a última limpeza).
