# Configuração e comandos

[English](CONFIGURATION.md) · [Toda a documentação](README.pt-BR.md)

Todas as chaves, as checagens da primeira execução, as opções dos instaladores e os limites. Os comandos do dia a dia estão em [COMMANDS.pt-BR.md](COMMANDS.pt-BR.md).

**Conteúdo:** [Configuração](#configuração) · [Primeira execução, sem orquestrador](#primeira-execução-sem-orquestrador) · [Para um agente de IA](#para-um-agente-de-ia) · [Instaladores](#instaladores) · [Limites](#limites)

## Configuração

Uma máquina tem uma única fonte de configuração.

**`config.json`** guarda todas as chaves, tokens inclusive, modo 600, sem variáveis de ambiente por cima. É `/etc/shutup-and-run/config.json`; no Windows esse caminho fica dentro da distribuição WSL, e os mesmos comandos chegam nele. A instalação no Windows o escreve. Só muda pelo CLI ou pela página local. Schema: [docs/schemas/worker-config.schema.json](schemas/worker-config.schema.json).

```
shutup-and-run config show                      # o arquivo todo, segredos como ***
shutup-and-run config keys                      # cada chave, o tipo, onde se edita
shutup-and-run config get max_slots
shutup-and-run config set poll_url "https://queue.example/poll?user=ana" --apply
shutup-and-run config unset max_job_memory --apply
shutup-and-run config validate                  # sai com 3 e o motivo quando inválido
shutup-and-run config apply                     # reinicia com o arquivo; containers continuam
shutup-and-run config reset                     # config de fábrica; tokens, nome e endereço mantidos
shutup-and-run status                           # idle, active, draining, failed, stopped
shutup-and-run doctor [--report]                # toda linha com falha tem um hint
shutup-and-run pause [--for 2h|day | --until 08:00] | resume   # volta a aceitar sozinho no fim
shutup-and-run jobs [--limit N]                 # as últimas tarefas: status, exit code, duração, motivo da falha
```

Todos são não interativos e aceitam `--json`. Toda falha, e toda linha do doctor que não está ok, traz um `hint` com o próximo passo, em inglês ou português (`config set language pt`; a página segue a mesma chave). O `status` diz quando o worker perguntou por trabalho pela última vez (`last_poll_at`, `last_poll_status`). Os valores da query da poll URL aparecem como `***` (`config get poll_url --reveal` mostra). Códigos de saída: `0` feito, `1` falhou ou não está saudável, `2` linha de comando errada, `3` configuração ou valor inválido (nada foi gravado). Um valor inválido nunca é salvo, e um arquivo danificado de outro jeito não derruba o serviço: ele roda com a cópia do último salvamento, ou com os padrões ociosos, e avisa.

**`config.toml` mais ambiente** é o que o instalador do Linux ainda escreve: `/etc/shutup-and-run/config.toml`, ou o arquivo indicado por `SHUTUP_AND_RUN_CONFIG`. Variáveis de ambiente sobrepõem o arquivo. Depois de mudar: `sudo systemctl restart shutup-and-run`; os jobs em execução sobrevivem. Numa máquina assim `shutup-and-run config` recusa e explica; `status`, `doctor`, `pause`, `resume` e `bans` funcionam. Uma máquina Linux usa `config.json` quando esse arquivo existe e `SHUTUP_AND_RUN_CONFIG` não aponta para um TOML. Não há conversor.

As chaves são as mesmas nos dois. Chave desconhecida é recusada.

| Chave | Ambiente | Significado |
| --- | --- | --- |
| `listen` | `SHUTUP_AND_RUN_LISTEN` | `ip:porta`. Padrão `127.0.0.1:8787`. O instalador do Linux escreve `0.0.0.0:8787`. |
| `token` | `SHUTUP_AND_RUN_TOKEN` | Obrigatório. Pelo menos 16 caracteres. O instalador do Linux guarda em `/etc/shutup-and-run/env`. |
| `max_slots` | `SHUTUP_AND_RUN_MAX_SLOTS` | Obrigatório. 1 a 256. O Windows instala 1. O instalador do Linux sugere um por CPU e por 2 GiB. |
| `allowlist` | `SHUTUP_AND_RUN_ALLOWLIST` | Imagens que podem rodar. Obrigatório, exceto com `poll_any_image`. Separadas por vírgula no ambiente. |
| `resource_profile` | `SHUTUP_AND_RUN_RESOURCE_PROFILE` | `shared-pc` ou `none`. Padrão `shared-pc` quando `worker_os` é `windows`, senão `none`. Veja [Protegendo o PC](CLIENT-PC.pt-BR.md#protegendo-o-pc). |
| `max_job_cpus` | `SHUTUP_AND_RUN_MAX_JOB_CPUS` | Máximo de CPU por job, e o padrão: `"1"`, `"0.5"`. Sem valor no perfil `none`: sem limite. |
| `max_job_memory` | `SHUTUP_AND_RUN_MAX_JOB_MEMORY` | O mesmo para memória: `"1.5g"` (ou `"1,5g"`, 0.4.13), `"512m"`. Um número sem unidade são bytes. Em um servidor, o painel web também muda este, `max_slots` e `min_free_memory` ([SERVER.md](SERVER.md#four-slots-and-only-two-jobs-049)). |
| `min_free_memory` | `SHUTUP_AND_RUN_MIN_FREE_MEMORY` | Nenhum job novo abaixo dessa memória disponível. `"0"`: não confere. |
| `min_free_disk` | `SHUTUP_AND_RUN_MIN_FREE_DISK` | O mesmo para o disco em que o Docker grava: o `data-root` do `/etc/docker/daemon.json`, senão `/var/lib/docker`. |
| `min_idle_secs` | `SHUTUP_AND_RUN_MIN_IDLE_SECS` | Só Windows: um job novo espera até o PC ficar estes segundos sem uso. `0` (o padrão): desligado. |
| `lend_hours` | `SHUTUP_AND_RUN_LEND_HOURS` | Quando a máquina é emprestada, no relógio dela (no Windows, o relógio do Windows que a pessoa vê): `"19-07"`, `"mon-fri 19-07; sat,sun"`, `"mon-fri 12:00-13:30"`. Uma janela noturna pertence ao dia em que começa. Fora dela nenhum job novo começa e o worker não faz poll; a página, o `status` e o `status.json` (`lending.resumes_at`) dizem quando abre a próxima janela. Sem a chave: a qualquer hora. |
| `lend_on_metered` | `SHUTUP_AND_RUN_LEND_ON_METERED` | Só Windows. `false` (o padrão): numa rede limitada (o roteador do celular, um plano móvel, uma conexão marcada como limitada) nenhum job novo começa e o worker não faz poll. `true`: quem usa o PC aceita que os jobs gastem esses dados. |
| `lend_on_presenting` | `SHUTUP_AND_RUN_LEND_ON_PRESENTING` | Só Windows. `false` (o padrão): enquanto a pessoa apresenta ou um programa está em tela cheia, nenhum job novo começa e o worker não faz poll. `true`: para uma máquina sem ninguém à frente, como uma máquina virtual acessada por Área de Trabalho Remota. |
| `default_timeout_secs` | `SHUTUP_AND_RUN_DEFAULT_TIMEOUT_SECS` | Padrão 3600. |
| `max_timeout_secs` | `SHUTUP_AND_RUN_MAX_TIMEOUT_SECS` | Padrão 21600. No máximo 7 dias. |
| `poll_url` | `SHUTUP_AND_RUN_POLL_URL` | Opcional. Liga o modo pull. |
| `poll_interval_secs` | `SHUTUP_AND_RUN_POLL_INTERVAL_SECS` | Segundos entre polls. Padrão 30, mínimo 30, no máximo 3600. Um valor menor é recusado (saída 3). Um que ficou numa config de versão antiga ainda carrega e roda como 30, com aviso no `doctor`. |
| `poll_token` (só JSON) | `SHUTUP_AND_RUN_POLL_TOKEN` | Quem esta máquina é para a URL de poll. Não é chave do TOML. |
| `poll_any_image` | `SHUTUP_AND_RUN_POLL_ANY_IMAGE` | Uma tarefa de poll pode indicar qualquer imagem. Precisa de `poll_url`. Permite `allowlist` vazia. Nunca vale para um push. |
| `worker_name`, `worker_os` | `SHUTUP_AND_RUN_WORKER_NAME`, `_WORKER_OS` | Vão no corpo do poll. Padrões: o hostname, o SO do binário. |
| `status_page` | `SHUTUP_AND_RUN_STATUS_PAGE` | A página local. Padrão false. |
| `admin_user`, `admin_password` (só JSON) | | O login da configuração avançada da página. |
| `http` | `SHUTUP_AND_RUN_HTTP` | `true` serve sem TLS. Só para localhost. |
| `tls_cert`, `tls_key` | `SHUTUP_AND_RUN_TLS_CERT`, `_TLS_KEY` | Arquivos PEM. Obrigatórios, exceto com `http = true`. |
| `auth_failures`, `ban_hours` | `SHUTUP_AND_RUN_AUTH_FAILURES`, `_BAN_HOURS` | Tokens errados antes do banimento (3), e a duração dele (48). |
| `trust_x_forwarded_for` | `SHUTUP_AND_RUN_TRUST_X_FORWARDED_FOR` | Só atrás de um proxy seu. Padrão false. |
| `history_path`, `history_days` | `SHUTUP_AND_RUN_HISTORY_PATH`, `_HISTORY_DAYS` | O arquivo SQLite, e por quanto tempo os jobs terminados ficam (30). |
| `log_lines` | `SHUTUP_AND_RUN_LOG_LINES` | Linhas de log guardadas por job. Padrão 200. |
| `prune_interval_secs` | `SHUTUP_AND_RUN_PRUNE_INTERVAL_SECS` | Remove containers terminados e imagens sem uso nesse intervalo. Padrão 0, desligado. Fora isso, as imagens que nenhuma tarefa usou em 30 dias são removidas uma vez por dia, sempre. |
| `reaper_interval_secs`, `purge_interval_secs` | `SHUTUP_AND_RUN_REAPER_INTERVAL_SECS`, `_PURGE_INTERVAL_SECS` | De quanto em quanto os timeouts são aplicados (2) e o histórico antigo é apagado (3600). |
| `docker_config` | `SHUTUP_AND_RUN_DOCKER_CONFIG` | Caminho do `config.json` do Docker, para imagens privadas. |
| `certificate_enabled`, `certificate_consent`, `certificate_name` (só JSON) | | Repasse de certificado. Escritas por `shutup-and-run certificate set`, não à mão. Padrão desligado. |
| `screen_view` | | A tela de uma tarefa rodando, quando a imagem serve noVNC na porta 6080: na página, para assistir ou controlar, e pela API com o token, para o monitor. Padrão desligado; ligado com `resource_profile = "server"`. Sem variável de ambiente: liga-se na máquina. |
| `cleanup_hours` | `SHUTUP_AND_RUN_CLEANUP_HOURS` | Só com `resource_profile = "server"`. Quando o servidor se limpa sozinho, no relógio dele: uma vez cada vez que a janela abre, mesmo com tarefas rodando, e ao voltar, se estava desligado na hora. Padrão `01-02; 13-14`; `sun 01-03` para só aos domingos ([o que ele remove](SERVER.md#what-keeps-the-disk-from-filling-100)). |
| `container_log_limit` | `SHUTUP_AND_RUN_CONTAINER_LOG_LIMIT` | 1.0.0, só em servidor Linux. O log de um container que não é tarefa, sem limite próprio, devolve o espaço acima deste tamanho, menos os últimos 10 MiB ([como ler depois](SERVER.md#what-keeps-the-disk-from-filling-100)). No mínimo `50m`, padrão `500m`, `0` nunca. |
| `robot_files` | | 1.1.0. Só com `resource_profile = "server"`. O robô cujo pedido traz `files` guarda uma pasta própria entre as execuções e lê uma comum. Padrão ligado desde a 1.3.0 (antes, desligado). O painel muda isto, o limite e os dias ([SERVER.md](SERVER.md#files-a-robot-keeps-110)); uma mudança posterior aqui é a que vale. Sem variável de ambiente, nesta e nas três abaixo: mudam-se na máquina. [Passo a passo](runbooks/arquivos-dos-robos.md). |
| `robot_files_dir` | | Onde ficam as pastas. Caminho completo. Padrão `/srv/shur-storage`, e `C:\Users\Public\shur-storage` no Windows. |
| `robot_files_max` | | O máximo que os robôs deste servidor guardam, somados: um tamanho (`100g`) ou uma parte do espaço livre do disco (`20%`, nunca menos de 512 MiB). Padrão `512m` desde a 1.3.0; `20%` onde `robot_files` está escrito aqui. |
| `robot_files_days` | | Arquivo sem uso por esse número de dias é apagado, menos numa pasta `keep`. Padrão `60`, `0` nunca. |
| `quick_scripts` | | 0.4.10. Scripts curtos de Python que o painel web manda (`POST /api/run`): uma imagem, `ghcr.io/nailtongomes/shutup-and-run-python`, aceita por push sem entrada na allowlist. Ligado com `resource_profile = "server"`, recusado fora dele; `false` desliga até para quem tem o token. Sem variável de ambiente: muda-se na máquina. [Passo a passo](runbooks/rodar-scripts.md). |

**Allowlist.** `ghcr.io/you/worker` permite qualquer tag ou digest desse repositório e nada mais: nem `ghcr.io/you/worker-evil`, nem `ghcr.io/you/other`. Uma entrada com tag permite exatamente aquele texto. Num servidor, o painel inclui e remove ([Permissões](SERVER.md#what-it-allows-changed-from-the-panel-140), 1.4.0); uma mudança posterior aqui é a última palavra. Um worker Windows usa `poll_any_image` no lugar: a única fonte de trabalho dele é a sua URL de poll.

**Imagens privadas.** `sudo docker login ghcr.io -u VOCE` na máquina. Uma tarefa não pode fornecer credenciais de registry.

**Logs.** Linux: `journalctl -u shutup-and-run -f`. Windows: `shutup-and-run wsl logs`. O token e o ambiente dos jobs nunca vão para o log.

## Primeira execução, sem orquestrador

Cinco comandos, todos não interativos, todos com `--json`. Nenhum altera a configuração do worker nem o histórico de tarefas.

```
shutup-and-run version --json                # o build, a plataforma, o runtime (docker ou wsl2), a versão da API
shutup-and-run config check                  # pré-checagem: config, Docker, armazenamento, limites, allowlist, host do poll
shutup-and-run demo                          # um container pelo caminho do próprio worker
shutup-and-run job validate task.json        # esta máquina aceitaria esta tarefa? Nada roda
shutup-and-run demo sign                     # um container assina um PDF fictício; a assinatura é verificada
```

- **`demo`** inicia `hello-world` (ou `--image`) do jeito que uma tarefa inicia: a allowlist, os limites por job e a admissão valem. Ele confere que o container saiu com 0, que o Docker aplicou mesmo os limites de CPU e memória, e que nada sobrou. Uma imagem que a máquina não pode rodar é uma falha com o comando que a libera, não algo que a demo contorna.
- **`job validate`** faz a mesma checagem do `POST /v1/jobs` num arquivo com uma tarefa (`-` para a entrada padrão, `--poll` para conferir como tarefa de poll). Sai com 3 e um código (`JOB_INVALID_JSON`, `JOB_INVALID_FIELD`, `JOB_IMAGE_NOT_ALLOWED`) quando a API responderia `400` ou `403`. Não baixa imagem, não ocupa slot, não grava histórico, e uma tarefa válida ainda pode ser recusada depois: slots, pausa, memória e disco livres e o download da imagem só são conferidos no envio.
- **`config check`** sai com 3 quando a própria configuração é inválida e com 1 quando algo em volta está errado. Uma URL de poll cujo host não responde em 8 segundos é um aviso (`POLL_UNREACHABLE`), não uma configuração inválida.
- **`demo sign`** precisa do programa openssl e da imagem `python:3.12-slim` na allowlist. Usa um certificado descartável, a menos que receba `--configured`. O PDF assinado vai para `--out` (padrão `shutup-and-run-demo-signed.pdf`).
- **`doctor --json`** dá a cada checagem um `code` estável ao lado de `name`, `status`, `detail` e `hint`: `DOCKER_UNAVAILABLE`, `CONFIG_INVALID`, `SERVICE_NOT_RUNNING`, `POLL_NOT_APPROVED`, `LOW_MEMORY`, e `NOME_OK` para a checagem que passou. A lista está em [docs/FOR-AGENTS.md](FOR-AGENTS.md#codes-and-hints).

## Para um agente de IA

[docs/FOR-AGENTS.md](FOR-AGENTS.md) é o guia: instalação, os problemas conhecidos e as correções. O que o doctor responde numa máquina com `language` em `pt` cuja última tarefa falhou (no Windows, as mesmas linhas vêm depois das checagens do WSL e do Docker). As dicas saem no idioma configurado; o detalhe de cada linha fica em inglês:

```text
$ shutup-and-run doctor
ok   config                 /etc/shutup-and-run/config.json
ok   docker                 answers
ok   service                running (active), listening on 127.0.0.1:8787
ok   resources              profile shared-pc; per job: cpu 1, memory 1.5 GiB (default of the profile shared-pc); a new job needs free memory 1.5 GiB (default of the profile shared-pc), free disk 5.0 GiB; free now: memory 15.1 GiB, disk 5.2 GiB
ok   safety                 healthy: nothing in the way of a new job
--   last-job               job c914c6e4bfec26c1e58959f054a3d01c (alpine): the container exited with code 3
                            hint: Leia o que ele imprimiu: `shutup-and-run jobs logs c914c6e4bfec26c1e58959f054a3d01c`.
ok   poll                   https://queue.example/poll?user=*** answers the service
the worker is ready

$ shutup-and-run jobs logs c914 --tail 2
abrindo o portal
Traceback: timeout waiting for login
```

O ciclo inteiro num PC Windows, sem nenhuma pergunta e sem editar nada à mão:

```powershell
# 1. Instalar. Sai com 0 só quando o worker está rodando.
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
shutup-and-run wsl install --poll-url "https://queue.example/poll?user=ana"

# 2. Configurar. Sai com 3 e o motivo num valor inválido; nada é gravado.
shutup-and-run config set max_job_memory 1g --apply --json

# 2b. Provar que funciona antes de qualquer orquestrador mandar trabalho.
shutup-and-run config check --json  # sai com 3: a config; com 1: Docker, armazenamento ou o host do poll
shutup-and-run demo --json          # um container, limites conferidos, nada deixado para trás
shutup-and-run job validate task.json --json   # sai com 3 e um código quando a tarefa seria recusada

# 3. Inspecionar o que está em vigor.
shutup-and-run status --json        # state, slots, limits, waiting_for, poll_error
shutup-and-run wsl limits --json    # o PC, o orçamento do WSL2, o .wslconfig

# 4. Diagnosticar. checks[] tem status ok|warn|fail, detail, e fix para cada problema.
shutup-and-run doctor --json

# 5. Corrigir com o comando em "fix" e rodar o doctor de novo. Ainda travado:
shutup-and-run doctor --report      # um relatório com segredos mascarados, e um link de issue

# 6. Reset de fábrica, do mais leve ao completo.
shutup-and-run config reset         # só a configuração; tokens mantidos
shutup-and-run wsl reset            # recria a distribuição; configuração mantida
shutup-and-run wsl reset --factory  # esquece a configuração também; precisa de nova aprovação
```

No Linux os mesmos comandos `status`, `doctor`, `pause`, `resume` e `config` rodam como root. Segredos aparecem como `***` em todo lugar, inclusive no `doctor --report`.

## Instaladores

**Linux**, `scripts/install.sh`:

| Variável | |
| --- | --- |
| `SHUTUP_AND_RUN_ALLOWLIST` | Imagens do primeiro `config.toml`. Sem ela o instalador escreve um valor provisório e avisa. |
| `SHUTUP_AND_RUN_MAX_SLOTS` | Substitui a quantidade de slots sugerida. |
| `SHUTUP_AND_RUN_PORT` | Padrão 8787. |
| `SHUTUP_AND_RUN_NO_UFW=1` | Não abre a porta no ufw. |
| `SHUTUP_AND_RUN_SHOW_TOKEN=1` | Imprime o token. |
| `SHUTUP_AND_RUN_BIN=./shutup-and-run` | Instala um binário que você já tem. Sem download, sem checksum: para um link lento, [baixe à parte](SERVER.md#a-slow-link). |
| `SHUTUP_AND_RUN_NO_JOURNALD=1` | Perfil de servidor: não limita o journal da máquina. |

**Nome curto** (0.2.64): todo instalador também cria `shur`, o mesmo programa com um nome mais rápido de digitar (`shur status`, `sudo shur upgrade`), só onde não há outro `shur` no PATH. Serviços, tarefas e a documentação usam o nome inteiro.

**Atualizar** (0.2.62): `sudo shutup-and-run upgrade`, em qualquer máquina Linux que ele instalou (worker, servidor, relay, compartilhamento de internet). `upgrade --check` só diz se há versão nova. No Windows e no celular ele imprime a linha de instalação, que é a atualização ali.

O download é conferido com o `SHA256SUMS` da mesma release. Rodar de novo atualiza o binário e mantém token, certificado e configuração. `--uninstall` remove o serviço e o binário; `--uninstall --purge` também remove `/etc/shutup-and-run` e `/var/lib/shutup-and-run`. Existe uma imagem de container, `ghcr.io/nailtongomes/shutup-and-run`, para quem roda tudo sob Docker; ela precisa do socket do Docker do host, que é root no host. A instalação por systemd é o caminho suportado.

**Windows 11**, `scripts/install.ps1`, depois `shutup-and-run wsl install`:

| Comando | |
| --- | --- |
| `wsl install [--poll-url URL] [--max-slots N] [--worker-name NOME] [--wsl-memory 4GB] [--wsl-processors 2]` | Instala ou atualiza. Mantém a configuração; muda só as opções informadas. |
| `wsl update` | Depois de um `.exe` novo: o binário Linux da mesma versão, e o worker reiniciado. O `install.ps1` roda isso. [Atualizar e corrigir](WINDOWS.md#update-and-repair). |
| `wsl doctor`, `doctor` | Confere tudo, com a correção de cada problema. |
| `wsl limits [--apply]` | Quanto do PC o WSL2 pode usar. |
| `wsl start`, `wsl stop`, `wsl logs` | A tarefa de logon e o log do supervisor. |
| `wsl reset [--factory]` | Recria uma distribuição quebrada. |
| `wsl uninstall [--purge]` | Remove a tarefa e a distribuição, e o `.wslconfig` que a instalação escreveu quando ninguém o mudou e não sobrou outra distribuição. |

Sem Docker Desktop e sem administrador, fora habilitar o WSL2 uma vez. O worker roda enquanto o usuário que instalou está logado. Todo o resto está em [docs/WINDOWS.md](WINDOWS.md). Um PC que não roda WSL2 não roda o `.exe`; o [fallback em shell](WINDOWS.md#when-the-exe-cannot-run) é outra coisa, mais fraca.

## Limites

- Um processo por daemon do Docker. Dois podem passar de `max_slots`.
- No Linux, parar o serviço não para os containers, e enquanto ele está parado ninguém aplica os timeouts.
- Timeout é SIGTERM, e SIGKILL 10 segundos depois; o `exit_code` do job é 137 nos dois casos.
- `job_key` vale por máquina. Outra máquina não a conhece.
- Sem fila, sem retry de job que falhou. Um container gerenciado não tem expressão cron, dependências nem captura de saída; um `always` que continua falhando é tentado a cada 15 minutos até alguém parar ou desativar.
- Modo gerenciado e push/pull são exclusivos em uma máquina. Para os dois, use duas máquinas.
- As definições gerenciadas, seus segredos e o modo ficam no arquivo de histórico dos jobs. No Windows, `shutup-and-run wsl reset` reconstrói a distribuição e esse arquivo junto: guarde os arquivos de definição (`managed show NOME` imprime um) e aplique de novo.
- No modo pull o servidor nunca fica sabendo que uma tarefa foi recusada ou descartada; o log do próprio worker fica. Veja [os limites do contrato](INTEGRATION-CONTRACT.md#9-limits-of-the-current-contract).
- A proteção de recursos é controle de admissão e limites de container, não uma garantia. Veja [Protegendo o PC](CLIENT-PC.pt-BR.md#protegendo-o-pc).
- O Windows roda o serviço Linux dentro do WSL2, só em modo pull, enquanto o usuário que instalou está logado. Parar o serviço, sair da sessão ou desligar encerra os containers. macOS está planejado: [docs/ROADMAP-windows-macos.md](history/ROADMAP-windows-macos.md).
