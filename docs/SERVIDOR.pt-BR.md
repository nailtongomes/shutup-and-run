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

- **7000**: os PCs chegam por ela, com o token ou pelo convite público (0.2.44).
- **8080** é o proxy: quem chega nela com o login de um PC usa a conexão daquele cliente. No compose de produção (0.2.44) ela fica aberta para contêineres de qualquer lugar (esta VPS, outra máquina, AWS Fargate, qualquer serverless), sem VPN e sem lista de IPs: a senha do PC é a proteção, e o monitor mostra o que fugir do comum ([Abuso: observar, suspender, liberar](#abuso-observar-suspender-liberar)). Quem preferir fechar pode limitar a uma lista de IPs.

## Produção numa VPS, do zero (Docker, Cloudflare, Caddy)

O roteiro curto para uma VPS com IP público onde os outros serviços já saem por cloudflared ou Caddy. O relay fica num compose só dele e não passa por nenhum dos dois. Depois disso, um contêiner em qualquer lugar do mundo usa a internet de um cliente com uma variável de ambiente, e nada mais.

1. **O nome.** No Cloudflare, um registro `A` `relay.seudominio.com` com o IP da VPS, em **somente DNS** (nuvem cinza). As portas 7000 e 8080 não são sites: o túnel do cloudflared e o Caddy não as levam, e a nuvem laranja as corta. Sem domínio também funciona, com o IP, mas aí trocar de máquina é convidar todos os PCs de novo; com o nome, é apontá-lo para a máquina nova.

2. **O firewall do painel do provedor** (na Hostinger, o firewall da VPS): entrada **7000/TCP** e **8080/TCP** de qualquer lugar.

3. **A pasta do relay**:

   ```bash
   sudo mkdir -p /opt/relay && cd /opt/relay
   sudo curl -fsSLO https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/relay/compose.yml
   echo "RELAY_TOKEN=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')" | sudo tee .env >/dev/null && sudo chmod 600 .env
   sudo docker compose up -d && sudo docker compose logs relay | head -3
   # relay 0.2.44: PCs on 0.0.0.0:7000 with a token, or from the public invitation, proxy on 0.0.0.0:8080 (any address, with a PC's password)
   ```

   `sudo cat /opt/relay/.env` mostra o token quando o monitor pedir. Ele é a chave do monitor (lista, aprovação, suspensão) e dos convites privados; nunca vai no convite público. A pasta toda (o compose e o `.env`) é o que copiar para levar o relay a outra máquina; o relay não guarda nada em disco.

4. **O monitor no seu notebook** (`shutup-and-run monitor on`): em **Relays de internet**, "+ Adicionar relay" com `relay.seudominio.com:7000`, o token e, como endereço do proxy para os contêineres, `relay.seudominio.com:8080`. A lista dos PCs aparece na mesma página dos seus servidores com contêineres.

5. **Os clientes**, de dois jeitos:
   - **Convite público** (o botão do relay): uma linha sem senha e sem token, que pode ir no seu site, num README ou para a IA do cliente. Quem rodar empresta a internet; o PC cria a própria senha e aparece no monitor **aguardando aprovação**. Nenhum contêiner o usa antes de você **Aprovar**: aí a senha dele vai para Valores (`INTERNET_<ID>`) e ele entra no env como qualquer outro.
   - **+ Novo PC**: você escolhe o id (o apelido do cliente, `ajus`) e o grupo; a linha leva a senha e já entra aprovado. É o jeito para um grupo de PCs com uma senha só (`vm-1+vm-2`, failover). **Copiar mensagem para o cliente** leva a linha com o que ela faz e o link para [INTERNET-CLIENTE.pt-BR.md](INTERNET-CLIENTE.pt-BR.md). O último tipo de máquina, **Um contêiner em outro lugar**, mostra `EGRESS_PROXY_URL=http://ajus:SENHA@relay.seudominio.com:8080`, para o segredo de uma tarefa fora do monitor.

6. **Os contêineres, em qualquer lugar.** Uma variável basta: `EGRESS_PROXY_URL=http://ID:SENHA@relay.seudominio.com:8080` (a imagem [rpa-worker-selenium](https://github.com/nailtongomes/rpa-worker-selenium) faz Python, Chrome, Firefox e Java saírem por ela, ou para antes de rodar se o PC não estiver lá), ou `HTTPS_PROXY` com o mesmo valor para outras imagens. Num servidor que o monitor empurra, **Env para contêineres** escreve as quatro com `{{kv.INTERNET_GRUPO}}`, e o monitor troca pela senha ao empurrar. Num job seu que sobe contêineres numa máquina dedicada e, sem vaga, em serverless de qualquer provedor (Fargate, Cloud Run, Azure Container Apps), é a mesma variável, tirada do seu cofre de segredos: sem VPN, sem IP fixo, sem configuração no relay.

7. **O dia a dia** está em [Abuso: observar, suspender, liberar](#abuso-observar-suspender-liberar) e [Atualizar, trocar senhas e remover](#atualizar-trocar-senhas-e-remover).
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
     ghcr.io/nailtongomes/shutup-and-run-relay:0.2.45
   docker logs -f relay     # "relay ...: PCs on 0.0.0.0:7000 with a token"
   ```

   **b) Num `docker compose` que você já tem**: cole este serviço nele e ponha `RELAY_TOKEN=...` no `.env` ao lado (o arquivo completo é [examples/relay/compose.yml](../examples/relay/compose.yml)):

   ```yaml
     relay:
       image: ghcr.io/nailtongomes/shutup-and-run-relay:0.2.45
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

## Abuso: observar, suspender, liberar

Sem atrito no começo: o relay não bloqueia nada sozinho. Ele conta o que costuma indicar abuso, e o monitor mostra em vermelho, no topo do cartão e no título da aba:

| Sinal | O que pode ser |
| --- | --- |
| **portas de e-mail** (25, 465, 587, 2525) | spam saindo pela casa de um cliente |
| **portas incomuns** (fora de 80 e 443) | SSH, bancos de dados, varredura; às vezes um sistema legítimo numa porta própria (8443) |
| **N endereços na última hora** (mais de 20 num PC) | a senha daquele PC está com mais gente do que deveria |
| **logins errados no proxy** (20 ou mais de um endereço, na última hora) | alguém tentando senhas |

Cada sinal também vira uma linha `relay: flag: ...` no log do relay, na primeira vez. Com um sinal, olhe e decida:

- **Suspender** (no PC, no monitor): nenhuma conexão nova sai por ele; ele continua conectado, para você analisar, e as conexões abertas terminam sozinhas. O contêiner que tentar recebe `403 ... suspended by the operator`. A suspensão fica guardada no monitor e é enviada de novo se o relay reiniciar (enquanto o monitor estiver aberto).
- **Liberar**: depois da análise, volta ao normal.
- **Trocar a senha** do PC ou do grupo (abaixo), se ela vazou.
- Um PC do convite público que você não quer: **Suspender** e **Esquecer**; ele nunca foi usado, porque ninguém tinha a senha dele.

## Atualizar, trocar senhas e remover

- **Atualizar:** com Docker, troque a versão na linha `image:` do compose e rode `docker compose up -d` (com `docker run`, recrie o container com a tag nova). Sem Docker, rode de novo a linha do relay (ou a do worker: ela reinicia o relay no binário novo). A ordem: o relay, depois o monitor (`shutup-and-run monitor on` no notebook, que confirma `monitor X running`), depois os PCs, quando quiserem: a coluna de versão do monitor mostra em amarelo quem está atrás, e o cliente roda a linha dele de novo. Um PC reconecta sozinho em segundos quando o relay reinicia.
- **Trocar a senha de um PC ou de um grupo** (vazou, ou você quer cortar quem a tem): no monitor, apague o valor `INTERNET_GRUPO` em Valores e faça "+ Novo PC" com o mesmo id e grupo; sai uma senha nova e uma linha nova, que o cliente roda. Um PC do convite público troca a dele quando o cliente roda `shutup-and-run internet off --forget` e a linha pública de novo (ele volta com outro id); aí **Aprovar** o novo, e **Esquecer** o velho. A partir daí, os contêineres com a senha antiga recebem `407` e os novos usam o valor novo; troque também o segredo das tarefas fora do monitor (a `EGRESS_PROXY_URL` do Fargate).
- **Parar de usar um PC** sem depender do cliente: **Suspender** no monitor (nenhuma conexão sai por ele, com qualquer senha), e **Esquecer** se for de vez. Ele continua conectado ao relay sem uso até o cliente rodar `shutup-and-run internet off`.
- **Trocar o token do relay** (só se ele vazou): um token novo no `.env`, `docker compose up -d` e o token novo no relay do monitor (Editar). Os PCs de convite privado caem e cada um roda uma linha nova de "+ Novo PC"; os do convite público não usam o token e continuam.
- **Cópia do monitor:** em **Salvar snapshot**, com uma senha, sai um arquivo com relays, tokens e valores; guarde-o fora do notebook. É a única coisa a guardar: o relay não guarda nada.
- **Remover:** `docker compose down` na pasta do relay (ou `docker rm -f relay`); sem Docker, `curl -fsSL .../install.sh | sudo bash -s -- --uninstall` tira o worker e o relay (com `--purge`, também a configuração e o token).

## Tarefas em outro servidor

Com o compose de produção (0.2.44), nada a fazer: o proxy em `relay.seudominio.com:8080` atende qualquer endereço com o login de um PC (`RELAY_PROXY_FROM=any`). Um contêiner na AWS, no Google, numa VPS de outro provedor ou no seu PC usa `http://ID:SENHA@relay.seudominio.com:8080`.

O que custa: entre o contêiner e o relay, a senha do proxy e o nome dos sites passam legíveis (o conteúdo HTTPS continua cifrado de ponta a ponta), e quem tiver uma senha usa aquele PC de onde estiver. Por isso o monitor mostra muitos endereços num PC só, portas incomuns e tentativas de senha, e suspende um PC com um clique.

Para fechar mais, quando quiser:

- **Só alguns IPs:** `RELAY_PROXY_FROM=198.51.100.20,198.51.100.32/28` no `.env` (os IPs de saída das suas tarefas, como o Elastic IP de um NAT Gateway). Os endereços privados (os contêineres desta VPS, as redes do Docker, uma VPN) continuam aceitos; qualquer outro recebe `403`, contado no log uma vez por minuto.
- **Só esta VPS e uma VPN:** `RELAY_PROXY_FROM=` (vazio) e, no compose, `"172.17.0.1:8080:8080"` (ou o endereço da VPN, `100.64.0.5:8080:8080`) no lugar de `"8080:8080"`. Sem Docker, `SHUTUP_AND_RUN_RELAY_PROXY=100.64.0.5:8080` na linha do relay.
- **Sem convite público:** `RELAY_PUBLIC=0`; só entram PCs com o token.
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
| A tarefa recebe `403` com `suspended by the operator` | O PC foi suspenso no monitor: **Liberar**. |
| A tarefa recebe `403` com `may not use the relay's proxy` | `RELAY_PROXY_FROM` tem uma lista, e o IP de saída dela não está nela. O log do relay diz qual foi recusado (`proxy refused ... the last from IP`). |
| Um PC do convite público diz `INTERNET_REFUSED` com `wrong or missing relay token` | O relay está sem `RELAY_PUBLIC=1` (ou é anterior à 0.2.44). |
| A tarefa não alcança `172.17.0.1:8080` | O relay foi instalado antes do Docker e ficou em `127.0.0.1`: rode a linha do relay de novo. |

## Segurança, em uma linha

O token só no monitor e nos convites privados; cada PC com a sua senha; nenhum PC do convite público usado sem a sua aprovação; os sinais de abuso no monitor, com suspensão em um clique. A ligação PC → relay ainda não é criptografada (HTTPS continua criptografado de ponta a ponta, mas a senha do proxy e os nomes dos sites passam legíveis): os riscos e os próximos passos estão em [INTERNET.md, Risks](INTERNET.md#risks-and-what-is-left-out).
