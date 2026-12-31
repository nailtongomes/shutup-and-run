# Comandos do dia a dia

[English](COMMANDS.md) · [Toda a documentação](README.pt-BR.md) · [Runbooks](runbooks/README.md)

O que se digita toda semana, por máquina. Tudo aceita `--json`, nada faz perguntas, e `shur` é o mesmo programa com nome curto.

**Onde você está?** [Servidor Linux](#servidor-linux) · [Servidor Windows](#servidor-windows) · [PC de cliente com Windows](#pc-de-cliente-com-windows-wsl) · [Máquina que empresta a internet](#máquina-que-empresta-a-internet) · [Relay](#relay) · [Painel web](#painel-web) · [De longe, com curl](#de-longe-com-curl)

**Não sabe o que há de errado?** Comece sempre por aqui. Cada linha com problema traz o próximo passo em `hint:`.

```bash
shutup-and-run doctor        # no Linux, com sudo
```

## Servidor Linux

| Para | Comando |
| --- | --- |
| Ver o estado | `sudo shutup-and-run status` |
| Descobrir o problema | `sudo shutup-and-run doctor` |
| Ver as últimas tarefas | `sudo shutup-and-run jobs --limit 20` |
| Ler o que uma tarefa imprimiu | `sudo shutup-and-run jobs logs --last` ou `jobs logs ID --tail 50` |
| Pausar e voltar | `sudo shutup-and-run pause --for 2h` · `sudo shutup-and-run resume` |
| Atualizar | `sudo shutup-and-run upgrade` (`--check` só pergunta) |
| Mudar as vagas | `sudo shutup-and-run config set max_slots 8 --apply` |
| Deixar os robôs guardarem arquivos entre as execuções | Já vem ligado na `1.3.0`: o limite fica em **Arquivos dos robôs**, no painel. Servidor mais antigo: `sudo shutup-and-run config set robot_files true --apply` |
| Mudar as imagens permitidas | **Permissões**, no card do servidor (1.4.0), ou `sudo shutup-and-run config set allowlist ghcr.io/voce/robo,ghcr.io/voce/outro --apply` |
| Pôr um serviço pequeno no ar, em um caminho do seu domínio | **Micro apps**, no painel web (1.5.0): [como](runbooks/micro-apps.md) |
| Ver a configuração, sem segredos | `sudo shutup-and-run config show` |
| Ler o token | `sudo shutup-and-run config get token --reveal` |
| Liberar um IP banido | `sudo shutup-and-run bans` · `sudo shutup-and-run bans lift 203.0.113.5` |
| Ver o log do serviço | `journalctl -u shutup-and-run -n 100` (`-f` acompanha) |
| Reiniciar o serviço | `sudo systemctl restart shutup-and-run` (as tarefas continuam) |
| Entrar numa imagem privada | `sudo docker login ghcr.io -u VOCE` |

`config set allowlist` troca a lista inteira: escreva todas as imagens, separadas por vírgula.

Numa instalação simples (`install.sh` sem `SHUTUP_AND_RUN_PROFILE=server` e sem a linha do monitor), a configuração fica em `/etc/shutup-and-run/config.toml` e o token em `/etc/shutup-and-run/env`: edite o arquivo e reinicie o serviço ([receitas](RECIPES.md#change-the-allowlist-or-the-slot-count)).

## Servidor Windows

No PowerShell, com o usuário que fica logado. Sem `sudo`.

| Para | Comando |
| --- | --- |
| Ver o estado | `shutup-and-run status` |
| Descobrir o problema | `shutup-and-run doctor` |
| Ver tarefas e logs | `shutup-and-run jobs` · `shutup-and-run jobs logs --last` |
| Pausar e voltar | `shutup-and-run pause --for 2h` · `shutup-and-run resume` |
| Mudar as vagas | `shutup-and-run config set max_slots 2 --apply` |
| Rodar pelo monitor os scripts que já estão na VM | `shutup-and-run config set local_scripts C:\robos\scripts --apply` |
| Baixar pelo monitor os arquivos que os scripts geram | `shutup-and-run config set local_outputs C:\robos\saida --apply` |
| Reiniciar a VM pelo monitor, quando ela esvaziar | Já vem ligado na `1.4.0`: **Reiniciar a máquina**, no card. Servidor mais antigo: `shutup-and-run config set remote_restart true --apply` |
| Encerrar drivers e Python que outros scripts deixaram | [`clean-leftovers.ps1`](../examples/windows/clean-leftovers.ps1), antes com `-DryRun`: [limpar processos presos](runbooks/vm-windows.md#limpar-processos-presos) |
| Mudar os scripts permitidos | **Permissões**, no card do servidor (1.4.0), ou `shutup-and-run config set allowlist https://scripts.example.com/rpa/ --apply` |
| Atualizar | **Atualizar** no monitor, ou `shutup-and-run upgrade`, com o servidor vazio: encerra os scripts que rodam |
| Atualizar um anterior à 0.3.14 | a linha abaixo, uma vez |

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

Ligar a área de trabalho no painel web, num servidor **já instalado**:

```powershell
$env:SHUTUP_AND_RUN_DESKTOP = "1"
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

Numa máquina nova, a linha vem de **+ Novo servidor**: [VM Windows](runbooks/vm-windows.md).

## PC de cliente com Windows (WSL)

| Para | Comando |
| --- | --- |
| Ver o estado | `shutup-and-run status` |
| Descobrir o problema | `shutup-and-run doctor` |
| Ler o que a última tarefa imprimiu | `shutup-and-run jobs logs --last` |
| Pausar e voltar | `shutup-and-run pause --for 2h` · `--for day` · `--until 08:00` · `resume` |
| Emprestar só em certos horários | `shutup-and-run config set lend_hours "mon-fri 19-07; sat,sun" --apply` |
| Reiniciar o worker | `shutup-and-run wsl stop` e `shutup-and-run wsl start` |
| Ver o log do worker | `shutup-and-run wsl logs` |
| Quanto do PC o WSL pode usar | `shutup-and-run wsl limits` |
| Atualizar | a mesma linha `irm … \| iex` de cima |
| Refazer um worker quebrado, mantendo a configuração | `shutup-and-run wsl reset` |
| Remover | `shutup-and-run wsl uninstall --purge` |

`wsl stop` encerra as tarefas que estão rodando. A pessoa no PC faz o principal pela página `http://127.0.0.1:8787/`.

## Máquina que empresta a internet

No Linux, com `sudo`.

| Para | Comando |
| --- | --- |
| Ligar | a linha de **+ Novo PC** do monitor |
| Ver se está conectada | `shutup-and-run internet status` |
| Pausar e voltar | `shutup-and-run internet pause --for 1h` · `internet resume` |
| Desligar | `shutup-and-run internet off` (`--forget` esquece também a senha) |

## Relay

Na pasta do compose, por exemplo `/opt/relay`.

| Para | Comando |
| --- | --- |
| Ver se está no ar | `sudo docker compose ps` |
| Ver o log | `sudo docker compose logs relay --tail 50` |
| Ver a renovação do certificado | `sudo docker compose logs certbot --tail 20` |
| Atualizar | troque a versão em `image:` e rode `sudo docker compose up -d` |
| Ler o certificado novo na hora | `sudo docker compose kill -s HUP relay` |

Um PC está conectado? (responde `"connected":true`)

```bash
curl https://ID:SENHA@relay.example.com:8080/status
```

## Painel web

Na pasta do compose do painel.

| Para | Comando |
| --- | --- |
| Ver o log | `docker compose logs monitor --tail 50` |
| Atualizar | troque a versão em `image:` e rode `docker compose up -d` |
| Trocar a credencial do administrador | `docker compose exec monitor /shutup-and-run monitor web-credential --dir /data` |

Trocar a credencial encerra todas as sessões abertas.

## De longe, com curl

Prefira o monitor. Para um script, defina uma vez:

```bash
SAR=https://relay.example.com:7000/s/meu-servidor    # ou https://IP:8787 com --cacert sar-cert.pem
AUTH="Authorization: Bearer $SAR_TOKEN"
```

```bash
curl -s -H "$AUTH" $SAR/health                                  # estado e vagas
curl -s -H "$AUTH" "$SAR/v1/jobs?state=running"                 # o que roda agora
curl -s -H "$AUTH" "$SAR/v1/jobs?state=ended&limit=20"          # o que terminou
curl -s -H "$AUTH" "$SAR/v1/jobs/ID?logs=true"                  # uma tarefa e o log dela
curl -s -H "$AUTH" -X DELETE $SAR/v1/jobs/ID                    # cancela
curl -s -H "$AUTH" $SAR/v1/repeats                              # repetições e agendas
curl -s -H "$AUTH" -X POST $SAR/v1/repeats/ID/run               # inicia uma repetição agora
curl -s -H "$AUTH" -X POST -d '{"draining":true}'  $SAR/v1/drain   # pausa (false retoma)
curl -s -H "$AUTH" -X POST -d '{"draining":true,"for_secs":3600}' $SAR/v1/drain   # por 1 hora, e volta sozinho (0.4.8)
curl -s -H "$AUTH" -X POST $SAR/v1/upgrade                      # atualiza um servidor vazio
```

Enviar uma tarefa:

```bash
curl -s -H "$AUTH" -H 'Content-Type: application/json' $SAR/v1/jobs \
  -d '{"image":"ghcr.io/voce/robo:1.0","job_key":"pedido-1001","timeout_secs":900,"env":{"COMPUTERNAME":"Robo NF"}}'
```

`202` aceitou, `200` essa `job_key` já rodou aqui, `429` cheio, `503` pausado ou sem memória ou disco. Mais: [a API em resumo](API.pt-BR.md).
