# Servidor com problema

[Runbooks](README.md)

**Quando:** o monitor mostra um servidor fora do ar, ou ele recusa todas as tarefas.

## Primeiro, na máquina

```bash
sudo shutup-and-run doctor
```

Cada linha com falha traz o próximo passo. No Windows, o mesmo sem `sudo`. Se nem o comando responde:

```bash
sudo systemctl status shutup-and-run
journalctl -u shutup-and-run -n 100
```

## O que o monitor mostra

| Código | Faça |
| --- | --- |
| `MONITOR_UNREACHABLE` | A máquina está ligada? O serviço roda? O firewall libera a 8787 para você? |
| `503` com o relay no meio | O servidor não está conectado ao relay. Rode o `doctor` e veja a linha `relay`. |
| `MONITOR_TOKEN_REJECTED` | O token mudou. No servidor: `sudo shutup-and-run config get token --reveal`. No monitor, **Editar** e salve. |
| `MONITOR_BANNED` | Três tokens errados baniram seu IP. No servidor: `sudo shutup-and-run bans lift SEU_IP`. Corrija o token e clique em Tentar de novo. |
| `MONITOR_CERT_CHANGED` | Só aceite a impressão digital nova se for a mesma que o servidor mostra (o `hint` traz o comando). |
| Atualização que não terminou | `journalctl -u shutup-and-run-upgrade` diz por quê. A versão anterior volta sozinha. |

## Está no ar, mas recusa tarefas

| Motivo | Faça |
| --- | --- |
| `draining` | Está pausado: **Retomar servidor**. |
| `no_slots` | Está cheio. Espere, cancele algo, ou aumente as vagas. |
| `low_disk` | [Libere disco](#disco-cheio). |
| `low_memory`, `memory_committed` | As tarefas em andamento reservam a memória toda. Espere, ou abra **Administração do servidor**, **Capacidade** (0.4.9): mostra quanto cada tarefa usa e o que mudar. |
| `image_not_present` | **Preparar imagem**. |

## Disco cheio

O servidor se limpa sozinho todo dia, à 1h e às 13h, e na hora em que o disco chega perto do mínimo. Também corta o log de container que passa de 500 MB sem limite. Se o aviso diz "precisa de você", isso não bastou:

1. Em **Administração do servidor**, clique em **Limpar agora** (**Limpar todos**, acima da lista, faz o mesmo em cada servidor). As tarefas continuam rodando; só um servidor anterior à 1.0.0 precisa estar vazio. Num servidor Windows ele também apaga os [temporários antigos](vm-windows.md#limpar-o-lixo-do-windows).
2. **Executar diagnóstico**, no mesmo lugar, mostra as últimas limpezas e os logs cortados. Para ler o log de um container depois do corte, use `docker logs --tail 1000 NOME`: sem o `--tail` ele aparece vazio.
3. Ainda cheio? Veja o que ocupa: `sudo docker system df` e `sudo du -xh --max-depth=2 / | sort -h | tail`. O servidor nunca apaga volumes nem containers que não são dele: isso é com você.
4. `sudo shutup-and-run doctor` diz quais containers estão sem limite de log, com as linhas para o Compose.

## Algo estranho rodando

O cartão **Observação** avisa de processador que nenhuma tarefa explica, imagem nunca vista e disco acabando. Em **Administração do servidor**, **Executar diagnóstico** mostra os processos e as portas abertas da própria máquina.

## Parar tudo já

Parar o serviço **não** para as tarefas no Linux. São dois comandos:

```bash
sudo systemctl stop shutup-and-run
sudo docker ps -q --filter label=shutup-and-run=1 | xargs -r sudo docker kill
```

Para voltar: `sudo systemctl start shutup-and-run`.

## Pedir ajuda

`sudo shutup-and-run doctor --report` gera um relatório sem segredos, com um link que abre uma issue.

Todos os códigos: [FOR-AGENTS.md](../FOR-AGENTS.md#codes-and-hints).
