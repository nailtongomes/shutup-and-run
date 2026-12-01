# Seu servidor: o relay para emprestar a internet dos clientes

Este guia é para você, operador: o servidor que recebe as conexões dos PCs dos clientes e por onde suas tarefas saem com o IP da casa de cada cliente. Os detalhes técnicos, as escolhas e os riscos estão em [INTERNET.md](INTERNET.md).

## Por que um servidor

O PC do cliente está atrás do roteador de casa e, muitas vezes, do CGNAT da operadora: ninguém consegue abrir uma conexão até ele. Então é o contrário: **o PC abre conexões até um servidor seu, com IP público**, e o relay devolve os pedidos das suas tarefas por elas. O relay é o mesmo programa (`shutup-and-run relay`), nada a mais para baixar.

```
 CASA DO CLIENTE                     SEU SERVIDOR (VPS com IP público)                INTERNET
┌──────────────────┐               ┌─────────────────────────────────────────┐
│ PC Windows       │  porta 7000   │  relay ─ porta 8080 (proxy, só interna) │
│ shutup-and-run   │──────────────►│    ▲                                    │
│ internet on      │ (o PC abre)   │    │ HTTPS_PROXY=http://ID:SENHA@...    │
└────────┬─────────┘               │  worker shutup-and-run (opcional)       │
         │                         │    └─ suas tarefas: requests, Chrome    │
         │                         └─────────────────────────────────────────┘
         └───────────── sai para o site com o IP da casa ─────────────────────►  site
```

- **7000** é a única porta aberta para a internet: os PCs chegam por ela, com o token.
- **8080** é o proxy: quem chega nela usa a conexão de um cliente. Ela fica no endereço interno do Docker, `172.17.0.1`, que as tarefas do worker no mesmo servidor alcançam e a internet não. Para tarefas em outra nuvem (AWS Fargate), ela pode ser publicada só para os IPs de lá: o firewall do provedor e o próprio relay (0.2.44) recusam o resto ([Tarefas em outro servidor](#tarefas-em-outro-servidor)).

## Produção numa VPS, do zero (Docker, Cloudflare, Caddy)

O roteiro curto para uma VPS com IP público onde os outros serviços já saem por cloudflared ou Caddy. O relay fica num compose só dele e não passa por nenhum dos dois.

1. **O nome.** No Cloudflare, um registro `A` `relay.seudominio.com` com o IP da VPS, em **somente DNS** (nuvem cinza). A porta 7000 é TCP puro, não HTTP: o túnel do cloudflared e o Caddy não a levam, e a nuvem laranja a corta. Sem domínio também funciona, com o IP, mas aí trocar de máquina é convidar todos os PCs de novo; com o nome, é apontá-lo para a máquina nova.

2. **O firewall do painel do provedor** (na Hostinger, o firewall da VPS): entrada **7000/TCP** de qualquer lugar; **8080/TCP** só se houver tarefas em outra nuvem, e só dos IPs dela (passo 6). O Docker publica portas por cima do `ufw`, então o firewall que vale é o do painel.

3. **A pasta do relay**:

   ```bash
   sudo mkdir -p /opt/relay && cd /opt/relay
   sudo curl -fsSLO https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/relay/compose.yml
   echo "RELAY_TOKEN=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')" | sudo tee .env >/dev/null && sudo chmod 600 .env
   sudo docker compose up -d && sudo docker compose logs relay | head -3
   # relay 0.2.44: PCs on 0.0.0.0:7000 with a token, proxy on 0.0.0.0:8080 (private addresses only)
   ```

   `sudo cat /opt/relay/.env` mostra o token quando o monitor pedir. A pasta toda (o compose e o `.env`) é o que copiar para levar o relay a outra máquina; o relay não guarda nada em disco.

4. **O monitor no seu notebook** (`shutup-and-run monitor on`): em **Relays de internet**, "+ Adicionar relay" com `relay.seudominio.com:7000`, o token e, como endereço do proxy para os contêineres, `relay.seudominio.com:8080` se houver tarefas em outra nuvem (passo 6), ou `172.17.0.1:8080` se elas rodam todas nesta VPS. A lista dos PCs aparece na mesma página dos seus servidores com contêineres.

5. **Cada cliente**: "+ Novo PC" com o id (o apelido do cliente, `ajus`) e o grupo; escolha o tipo de máquina e **Copiar mensagem para o cliente**. Ele (ou a IA dele) cola a linha; a mensagem aponta para [INTERNET-CLIENTE.pt-BR.md](INTERNET-CLIENTE.pt-BR.md). No mesmo quadro, antes de fechar, **Um contêiner em outro lugar** mostra `EGRESS_PROXY_URL=http://ajus:SENHA@relay.seudominio.com:8080`: é o que vai para o segredo de uma tarefa fora do monitor (passo 6). Depois de fechado, a senha não aparece mais na página.

6. **As tarefas.** Num worker ou servidor que o monitor empurra, **Env para contêineres** põe `HTTPS_PROXY`, `HTTP_PROXY`, `PROXY_STATUS_URL` e `EGRESS_PROXY_URL` com `{{kv.INTERNET_GRUPO}}`, e o monitor troca pela senha ao empurrar. A imagem [rpa-worker-selenium](https://github.com/nailtongomes/rpa-worker-selenium) lê a `EGRESS_PROXY_URL` e faz Python, Chrome, Firefox e Java saírem por ela, ou para antes de rodar se o PC não estiver lá. Para o AWS Fargate, veja [Tarefas em outro servidor](#tarefas-em-outro-servidor).

7. **A manutenção** está em [Atualizar, trocar senhas e remover](#atualizar-trocar-senhas-e-remover).

## O tamanho do servidor

- Uma VPS Ubuntu pequena basta: numa rajada de 2000 conexões o relay usou 43 MB e menos de um segundo de processador ([INTERNET.md, "How many at once"](INTERNET.md#how-many-at-once)). Com o worker junto, o que as suas tarefas precisarem. O limite de verdade são as 140 conexões de cada PC e o upload de cada casa.
- Dê ao relay um **nome DNS** (`relay.seudominio.com`) e convide os PCs com ele, não com o IP: para levar o relay a outra máquina, basta copiar o compose e o `.env` e apontar o nome para ela. Nenhum PC precisa ser convidado de novo.
- O que pesa é a **banda**: todo o tráfego que as tarefas fazem pelos clientes passa pelo servidor. Com as tarefas no mesmo servidor, cada byte passa uma vez (do PC para o relay); o trecho relay → tarefa é local.
- Um PC de cliente atende bem algumas tarefas ao mesmo tempo. O limite é o **upload da internet do cliente**: tudo que os sites mandam entra no PC e sai de novo para o relay.

## Montar, passo a passo

1. **Um servidor Linux com IP público** (uma VPS serve; para o jeito *a* ou *b* abaixo, com Docker). No painel do provedor, libere a porta **7000/TCP** de entrada. Se ele usa `ufw`, a linha sem Docker abre a 7000 nele; com Docker, o Docker já publica a porta.

2. **O worker, se as tarefas vão rodar neste servidor** (antes do relay, para o Docker já existir):

   ```bash
   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/voce/seu-robo bash
   ```

3. **O relay**, de um destes três jeitos (escolha um):

   **a) Docker, um comando** (o mais simples, a imagem [`ghcr.io/nailtongomes/shutup-and-run-relay`](https://github.com/nailtongomes/shutup-and-run/pkgs/container/shutup-and-run-relay), uns 20 MB, publicada a cada release):

   ```bash
   TOKEN=$(head -c 24 /dev/urandom | base64 | tr -d '/+='); echo "guarde o token: $TOKEN"
   docker run -d --name relay --restart unless-stopped \
     --init --ulimit nofile=65536 \
     -p 7000:7000 -p 172.17.0.1:8080:8080 \
     -e SHUTUP_AND_RUN_RELAY_TOKEN="$TOKEN" \
     ghcr.io/nailtongomes/shutup-and-run-relay:0.2.43
   docker logs -f relay     # "relay ...: PCs on 0.0.0.0:7000 with a token"
   ```

   **b) Num `docker compose` que você já tem**: cole este serviço nele e ponha `RELAY_TOKEN=...` no `.env` ao lado (o arquivo completo é [examples/relay/compose.yml](../examples/relay/compose.yml)):

   ```yaml
     relay:
       image: ghcr.io/nailtongomes/shutup-and-run-relay:0.2.43
       environment:
         SHUTUP_AND_RUN_RELAY_TOKEN: ${RELAY_TOKEN:?put RELAY_TOKEN in .env}
       ports:
         - "7000:7000"
         - "172.17.0.1:8080:8080"
       restart: unless-stopped
       read_only: true
       init: true
       mem_limit: 512m
       ulimits:
         nofile: 65536
       logging:
         driver: json-file
         options:
           max-size: "10m"
           max-file: "3"
   ```

   `init: true` faz um `docker compose up -d` trocar o relay na hora, não depois de 10 s. `nofile: 65536` porque cada conexão usa dois arquivos abertos: com o padrão de 1024, o relay para em umas 450 conexões. O log tem uma linha por conexão e fica em 30 MB.

   Os outros serviços desse compose usam o proxy em `relay:8080`; as tarefas do worker, em `172.17.0.1:8080`.

   **c) Sem Docker, em uma linha** (serviço systemd `shutup-and-run-relay`):

   ```bash
   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo SHUTUP_AND_RUN_RELAY_SERVER=1 bash
   ```

   Ela cria o token (`/etc/shutup-and-run/relay_token`), o serviço (volta sozinho depois de um reinício ou de uma queda) e imprime o que passar aos clientes. O token aparece só com `SHUTUP_AND_RUN_SHOW_TOKEN=1`; senão, `sudo cat /etc/shutup-and-run/relay_token`.

   **Mais simples, com o monitor no seu PC** (`shutup-and-run monitor on`, 0.2.41): em **Relays de internet**, "+ Adicionar relay" com `IP_DO_SERVIDOR:7000` e o token. A página passa a listar os PCs (lidos na própria porta 7000, com o token): conectado há quanto tempo ou **fora há quanto tempo**, de qual endereço, quantas conexões e quantos contêineres usam cada um. Um PC que cai aparece em vermelho no título do cartão e na aba (`(1)`) em cerca de 30 s. Em **+ Novo PC**, o monitor gera a senha, guarda em Valores e mostra uma linha só para colar na máquina (Windows, VM Windows sem login, Android ou Linux). **Copiar mensagem para o cliente** leva a linha com o que ela faz, onde colar e como pausar, e o link para [INTERNET-CLIENTE.pt-BR.md](INTERNET-CLIENTE.pt-BR.md), escrito para o cliente ou para o assistente de IA dele. O id do PC é o apelido do cliente no relay (`ajus`): quantos contêineres quiser usam o mesmo login ao mesmo tempo, até 140 conexões juntas. **Env para contêineres** monta o `HTTPS_PROXY` com os PCs na ordem que você marcar, sem a senha à vista (`{{kv.INTERNET_GRUPO}}`). Os passos 4 e 5 abaixo são a forma manual. Para atualizar o monitor no Windows, rode `shutup-and-run monitor on` de novo: desde a 0.2.43 ele encerra o monitor que está rodando, põe a versão nova no lugar e confirma `monitor 0.2.43 running`; a linha de instalação do Windows já faz isso quando o monitor está instalado.

4. **O login de cada cliente.** O seu backend escolhe um id e uma senha por PC (a senha com 16 a 128 letras, números, `-`, `_` ou `.`), por exemplo:

   ```bash
   echo "pc-cliente-01:$(head -c 18 /dev/urandom | base64 | tr -d '/+=')"
   ```

   e guarda junto com o cliente. Assim nada precisa voltar do PC.

5. **No PC do cliente** (ele, ou a IA dele, num PowerShell comum, sem administrador):

   ```powershell
   $env:SHUTUP_AND_RUN_RELAY = "IP_DO_SERVIDOR:7000"
   $env:SHUTUP_AND_RUN_RELAY_TOKEN = "O_TOKEN"
   $env:SHUTUP_AND_RUN_INTERNET_LOGIN = "pc-cliente-01:A_SENHA"
   irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
   ```

   Ou, se o seu backend responde a [descoberta](#a-url-de-poll-diz-onde-está-o-relay), só o sim do cliente e a URL:

   ```powershell
   $env:SHUTUP_AND_RUN_POLL_URL = "https://seu-backend.exemplo/poll"
   $env:SHUTUP_AND_RUN_POLL_TOKEN = "O_TOKEN_DESTE_CLIENTE"   # opcional: diz ao backend quem é
   $env:SHUTUP_AND_RUN_LEND_INTERNET = "1"
   irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
   ```

   Termina com `connected` em alguns segundos. A partir daí o PC conecta sozinho a cada logon; a pessoa pausa ou desliga em http://127.0.0.1:8788/. Num PC com WSL2 e folga, a mesma linha também instala o worker (containers no PC); num PC sem, só a internet.

6. **Nas suas tarefas**, o proxy vai no `env`:

   ```json
   "env": {"HTTPS_PROXY": "http://pc-cliente-01:A_SENHA@172.17.0.1:8080",
           "HTTP_PROXY": "http://pc-cliente-01:A_SENHA@172.17.0.1:8080"}
   ```

   Antes de uma tarefa longa, veja se o PC está lá: `curl http://pc-cliente-01:A_SENHA@172.17.0.1:8080/status` responde `"connected":true`. Código para requests, Selenium, Playwright, Puppeteer, Node e n8n: [INTERNET.md, Examples](INTERNET.md#examples-curl-requests-selenium-playwright-puppeteer-node-n8n).

   Todos os PCs de uma vez, com o token do relay: `curl -s -H "Authorization: Bearer $TOKEN" http://172.17.0.1:8080/pcs` lista id, se está conectado, conexões abertas agora e bytes desde que o relay subiu (nunca senha nem endereço).

   Da internet (0.2.41), o mesmo `GET /pcs` responde também na porta 7000, a dos PCs, com o token: é por ali que o monitor no seu PC lê a lista, sem abrir porta nova.

   **Se uma internet cair, outra assume** (0.2.41): PCs com a mesma senha entram num login só, na ordem de preferência, `vm-1+vm-2+celular`:

   ```json
   "env": {"HTTPS_PROXY": "http://vm-1+vm-2+celular:A_SENHA@172.17.0.1:8080"}
   ```

   Cada conexão nova sai pelo primeiro da lista que está conectado e tem vaga; enquanto o vm-1 estiver de pé, o IP é sempre o dele. Uma conexão já aberta fica no PC dela e termina com ele: o site vê o IP mudar na troca. `/status` com esse login diz qual está em uso (`"using"`). Desde a 0.2.42, quando a internet de uma casa cai, a primeira conexão espera 3 s e passa para o próximo PC, e as seguintes já vão direto (antes eram uns 35 s de `502`). Numa rajada, as conexões esperam o primeiro PC repor as suas em vez de vazar para o celular enquanto ele ainda tem vaga. Desde a 0.2.43, um PC pausado pelo cliente (ou na bateria, numa apresentação, numa rede limitada) aparece no monitor em amarelo, "em espera", com o motivo e a hora em que volta, e não como fora; a coluna de versão mostra quem precisa rodar a linha de novo; e um PC que estava desligado quando o relay reiniciou continua na lista como fora. Atualize o relay antes dos PCs.

## A URL de poll diz onde está o relay

Para não passar endereço, token e login a cada cliente, o seu backend pode responder isso. Quando a pessoa liga a internet com `SHUTUP_AND_RUN_LEND_INTERNET=1` (ou `shutup-and-run internet on --discover URL`), o PC faz **um** `POST` na sua URL de poll:

```json
{"worker": "DESK-07", "os": "windows", "arch": "x86_64", "version": "0.2.28", "lend": "internet"}
```

com `Authorization: Bearer <token do poll>` quando o cliente tem um. O `"lend": "internet"` diferencia do poll de tarefas. Responda `200`:

```json
{"relay": "IP_DO_SERVIDOR:7000", "token": "O_TOKEN_DO_RELAY", "login": "pc-cliente-01:A_SENHA"}
```

- `relay` é obrigatório; `token`, se o seu relay pede; `login`, o que o backend escolheu para esse PC (guarde-o: é o que as tarefas usam).
- Qualquer outra resposta, e o PC não liga nada e diz o motivo.
- É perguntado uma vez, quando a pessoa liga. Para mudar o relay, a linha de instalação roda de novo.
- O contrato completo: [INTEGRATION-CONTRACT.md, Internet discovery](INTEGRATION-CONTRACT.md#internet-discovery).

**Sem escrever backend: n8n neste servidor.** O fluxo [examples/n8n/worker-orchestrator.json](../examples/n8n/worker-orchestrator.json) já é uma URL de poll (aprovação de PCs, fila, callbacks) e responde também a descoberta: gera e guarda um login por PC e devolve relay, token e login. Para mandar uma tarefa pela internet de um PC, enfileire com `"via_internet": "ID_DO_PC"`: o fluxo põe o `HTTPS_PROXY` daquele PC na tarefa e a entrega ao worker deste servidor. Passo a passo em [examples/n8n/README.md, "Internet sharing"](../examples/n8n/README.md#9-internet-sharing).

## O teste de dois minutos

Com um PC conectado (passo 5), no servidor:

```bash
curl -s https://api.ipify.org; echo        # o IP do servidor
docker run --rm curlimages/curl -s -x http://pc-cliente-01:A_SENHA@172.17.0.1:8080 https://api.ipify.org; echo
                                           # o IP da casa do cliente
journalctl -u shutup-and-run-relay -n 20   # "PC pc-cliente-01 connected", uma linha por pedido
```

O segundo `curl` roda num container na rede padrão do Docker, como uma tarefa do worker: se ele mostra o IP do cliente, as tarefas também vão.

## Atualizar, trocar senhas e remover

- **Atualizar:** com Docker, troque a versão na linha `image:` do compose e rode `docker compose up -d` (com `docker run`, recrie o container com a tag nova). Sem Docker, rode de novo a linha do relay (ou a do worker: ela reinicia o relay no binário novo). A ordem: o relay, depois o monitor (`shutup-and-run monitor on` no notebook, que confirma `monitor X running`), depois os PCs, quando quiserem: a coluna de versão do monitor mostra em amarelo quem está atrás, e o cliente roda a linha dele de novo. Um PC reconecta sozinho em segundos quando o relay reinicia.
- **Trocar a senha de um PC ou de um grupo** (vazou, ou você quer cortar quem a tem): no monitor, apague o valor `INTERNET_GRUPO` em Valores e faça "+ Novo PC" com o mesmo id e grupo; sai uma senha nova e uma linha nova, que o cliente roda. A partir daí, os contêineres com a senha antiga recebem `407` e os novos usam o valor novo; troque também o segredo das tarefas fora do monitor (a `EGRESS_PROXY_URL` do Fargate).
- **Parar de usar um PC** sem depender do cliente: tire-o do env das tarefas e use **Esquecer** no monitor. Ele continua conectado ao relay sem uso até o cliente rodar `shutup-and-run internet off`. Para que nenhum contêiner com a senha antiga ainda use, troque a senha do grupo (item acima).
- **Trocar o token do relay** (só se ele vazou: todos os PCs caem): um token novo no `.env`, `docker compose up -d`, o token novo no relay do monitor (Editar), e cada cliente roda uma linha nova de "+ Novo PC".
- **Cópia do monitor:** em **Salvar snapshot**, com uma senha, sai um arquivo com relays, tokens e valores; guarde-o fora do notebook. É a única coisa a guardar: o relay não guarda nada.
- **Remover:** `docker compose down` na pasta do relay (ou `docker rm -f relay`); sem Docker, `curl -fsSL .../install.sh | sudo bash -s -- --uninstall` tira o worker e o relay (com `--purge`, também a configuração e o token).

## Tarefas em outro servidor

O proxy só atende quem você deixar. Dois jeitos:

**a) AWS Fargate, ou outra nuvem com IP de saída fixo (0.2.44).** As tarefas saem por um NAT Gateway com Elastic IP (no Fargate, sub-rede privada com NAT; numa sub-rede pública o IP muda a cada tarefa). Esse IP vai no `.env` do relay e no firewall do painel (8080 só dele), e o compose publica a 8080:

```bash
# /opt/relay/.env
RELAY_PROXY_FROM=198.51.100.20          # o Elastic IP do NAT; vários: 198.51.100.20,198.51.100.21 ou uma rede /28
```

```yaml
    ports:
      - "7000:7000"
      - "8080:8080"      # no lugar de "172.17.0.1:8080:8080"
```

Depois de `docker compose up -d`, o log diz `proxy on 0.0.0.0:8080 (private addresses and 1 of --proxy-from)`. O relay responde `403` a qualquer endereço público fora da lista e conta as recusas no log, uma linha por minuto. Os endereços privados (os contêineres desta VPS, as redes do Docker, uma VPN) continuam aceitos. Na definição da tarefa do Fargate, a `EGRESS_PROXY_URL` vem do Secrets Manager, com o valor de "Um contêiner em outro lugar" (`http://ajus:SENHA@relay.seudominio.com:8080`, ou `http://ajus-1+ajus-2:SENHA@...` para um grupo). Para conferir, de uma tarefa lá: `curl -x "$EGRESS_PROXY_URL" https://api.ipify.org` mostra o IP do cliente; de outra máquina qualquer, `403`.

O que custa: entre a AWS e a VPS, a senha do proxy e o nome dos sites passam legíveis (o conteúdo HTTPS continua cifrado de ponta a ponta). A lista de IPs impede que outra pessoa use o proxy mesmo com a senha.

**b) Uma VPN** (Tailscale, WireGuard) entre o relay e os outros servidores, com o proxy no endereço da VPN: no Docker, `-p 100.64.0.5:8080:8080` no lugar de `-p 172.17.0.1:8080:8080`; sem Docker,

```bash
curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_RELAY_SERVER=1 SHUTUP_AND_RUN_RELAY_PROXY=100.64.0.5:8080 bash
```

As tarefas de lá usam `http://ID:SENHA@100.64.0.5:8080`. Os endereços da VPN são privados: o relay os aceita sem lista.

## Quando algo não funciona

| O que acontece | Por quê, e o que fazer |
| --- | --- |
| O PC diz `INTERNET_RELAY_UNREACHABLE` | A 7000 não está liberada no firewall do provedor, ou o relay está parado: `systemctl status shutup-and-run-relay`. |
| O PC diz `INTERNET_REFUSED` com `wrong or missing relay token` | O token do PC não é o do relay (`SHUTUP_AND_RUN_RELAY_TOKEN` do container, ou `/etc/shutup-and-run/relay_token`). |
| `internet on --discover` diz `answered 204 with no relay for this PC` | O seu backend não respondeu `200` com `relay` ao corpo com `"lend": "internet"`. |
| O PC diz `INTERNET_REFUSED` com `update it` | O PC está numa versão antiga: rode a linha de instalação dele de novo. |
| `/status` responde `401` | O id ou a senha da tarefa não são os do PC. |
| A tarefa recebe `503` | O PC não está conectado agora (desligado, dormindo, pausado, fora do horário, bateria baixa, rede limitada), ou já leva 140 conexões e nenhuma terminou em 10 s. Tente de novo mais tarde, ou use um login de vários PCs (`vm-1+vm-2`). |
| O log do relay diz `open files limited to 1024` | Falta `ulimits: nofile: 65536` no compose (ou `--ulimit nofile=65536` no `docker run`). |
| A tarefa em outra nuvem recebe `403` com `--proxy-from` | O IP de saída dela não está em `RELAY_PROXY_FROM`. O log do relay diz qual foi recusado (`proxy refused ... the last from IP`). |
| A tarefa não alcança `172.17.0.1:8080` | O relay foi instalado antes do Docker e ficou em `127.0.0.1`: rode a linha do relay de novo. |

## Segurança, em uma linha

Só a 7000 aberta para todos, o token em todo PC, a 8080 só para os seus contêineres (o Docker, uma VPN, ou os IPs de `RELAY_PROXY_FROM`). A ligação PC → relay ainda não é criptografada (HTTPS continua criptografado de ponta a ponta, mas a senha do proxy e os nomes dos sites passam legíveis): os riscos e os próximos passos estão em [INTERNET.md, Risks](INTERNET.md#risks-and-what-is-left-out).
