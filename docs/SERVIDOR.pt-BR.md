# Seu servidor: o relay para emprestar a internet dos clientes

[Toda a documentação](README.pt-BR.md) · [Comandos do dia a dia](COMMANDS.pt-BR.md)

**Conteúdo:** [Por que um servidor](#por-que-um-servidor) · [Produção numa VPS, do zero](#produção-numa-vps-do-zero-docker-cloudflare-caddy) · [O tamanho do servidor](#o-tamanho-do-servidor) · [Montar, passo a passo](#montar-passo-a-passo) · [A URL de poll diz onde está o relay](#a-url-de-poll-diz-onde-está-o-relay) · [O teste de dois minutos](#o-teste-de-dois-minutos) · [Abuso: observar, suspender, liberar](#abuso-observar-suspender-liberar) · [Atualizar, trocar senhas e remover](#atualizar-trocar-senhas-e-remover) · [O monitor no mesmo servidor, como painel web](#o-monitor-no-mesmo-servidor-como-painel-web-0256-telas-e-permissões-0257) · [Tarefas em outro servidor](#tarefas-em-outro-servidor) · [Quando algo não funciona](#quando-algo-não-funciona) · [Segurança, em uma linha](#segurança-em-uma-linha) · [Automações no monitor](#automações-no-monitor-033)

Este guia é para você, operador: o servidor que recebe as conexões dos PCs dos clientes e por onde suas tarefas saem com o IP da casa de cada cliente. Os detalhes técnicos, as escolhas e os riscos estão em [INTERNET.md](INTERNET.md).

## Por que um servidor

O PC do cliente está atrás do roteador de casa e, muitas vezes, do CGNAT da operadora: ninguém consegue abrir uma conexão até ele. Então é o contrário: **o PC abre conexões até um servidor seu, com IP público**, e o relay devolve os pedidos das suas tarefas por elas. O relay é o mesmo programa (`shutup-and-run relay`), nada a mais para baixar.

```
 CASA DO CLIENTE                     SEU SERVIDOR (VPS com IP público)                INTERNET
┌──────────────────┐               ┌─────────────────────────────────────────┐
│ PC Windows       │  porta 7000   │  relay ─ porta 8080 (proxy HTTPS)       │
│ shutup-and-run   │──────────────►│    ▲                                    │
│ internet on      │ (TLS, o PC    │    │ HTTPS_PROXY=https://ID:SENHA@...   │
└────────┬─────────┘    abre)      │  worker shutup-and-run (opcional)       │
         │                         │    └─ suas tarefas: requests, Chrome    │
         │                         └─────────────────────────────────────────┘
         └───────────── sai para o site com o IP da casa ─────────────────────►  site
```

- **7000**: os PCs chegam por ela, em TLS (0.2.46), com o token dos PCs ou pelo convite público (0.2.44).
- **8080** é o proxy HTTPS: quem chega nela com o login de um PC usa a conexão daquele cliente. No compose de produção (0.2.44) ela fica aberta para contêineres de qualquer lugar (esta VPS, outra máquina, AWS Fargate, qualquer serverless), sem VPN e sem lista de IPs: a senha do PC é a proteção, e o monitor mostra o que fugir do comum ([Abuso: observar, suspender, liberar](#abuso-observar-suspender-liberar)). Quem preferir fechar pode limitar a uma lista de IPs.

## Produção numa VPS, do zero (Docker, Cloudflare, Caddy)

O roteiro curto para uma VPS com IP público onde os outros serviços já saem por cloudflared ou Caddy. O relay fica num compose só dele, com **TLS** (0.2.46) e um certificado do Let's Encrypt que ele mesmo emite e renova pelo DNS da Cloudflare; não passa pelo cloudflared nem pelo Caddy, e não precisa das portas 80 e 443. Depois disso, um contêiner em qualquer lugar do mundo usa a internet de um cliente com uma variável de ambiente, e nada mais. Os detalhes (o que o TLS cobre, a renovação, certificado próprio, migração): [INTERNET.md, "TLS and certificates"](INTERNET.md#tls-and-certificates).

1. **O nome.** No Cloudflare, um registro `A` `relay.seudominio.com` com o IP da VPS, em **somente DNS** (nuvem cinza). As portas 7000 e 8080 não são sites: o túnel do cloudflared e o Caddy não as levam, e a nuvem laranja as corta. O certificado é emitido para esse nome; os PCs, o monitor e os contêineres usam o nome, nunca o IP, e trocar de máquina é apontá-lo para a nova.

2. **Um token de API da Cloudflare** para o desafio DNS-01: My Profile, API Tokens, Create Token, o modelo "Edit zone DNS", limitado a essa zona. Ele fica só no `.env` do servidor e só o serviço `certbot` o lê.

3. **O firewall do painel do provedor** (na Hostinger, o firewall da VPS): entrada **7000/TCP** e **8080/TCP** de qualquer lugar.

4. **A pasta do relay**:

   ```bash
   sudo mkdir -p /opt/relay && cd /opt/relay
   for f in compose.yml certbot.sh .env.example; do
     sudo curl -fsSLO https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/relay/$f
   done
   sudo cp .env.example .env && sudo chmod 600 .env
   sudo nano .env   # RELAY_DOMAIN, RELAY_TOKEN, RELAY_ADMIN_TOKEN (dois diferentes), CLOUDFLARE_API_TOKEN
   sudo docker compose up -d && sudo docker compose logs relay | head -3
   # relay 0.2.46: PCs on 0.0.0.0:7000 with a token, ... ; TLS, certificate sha256 ..., expires ...
   ```

   Cada token: `head -c 24 /dev/urandom | base64 | tr -d '/+='`. O **`RELAY_TOKEN`** é dos PCs: vai nos convites privados. O **`RELAY_ADMIN_TOKEN`** é do operador: só o monitor o tem (lista, aprovação, suspensão), nunca vai em convite, e o token dos PCs não abre nada disso. Na primeira vez o `certbot` leva um ou dois minutos para emitir; o relay sobe em seguida. A pasta toda (o compose, o `certbot.sh` e o `.env`) é o que copiar para levar o relay a outra máquina.

5. **A renovação é sozinha.** O `certbot` olha duas vezes por dia e renova 30 dias antes do fim; o relay lê o certificado novo em até 10 minutos, **sem reiniciar e sem derrubar nenhuma conexão** (`sudo docker compose kill -s HUP relay` lê na hora). Se a renovação falhar (o token da Cloudflare revogado, o Let's Encrypt fora do ar), o certificado em uso continua, e a partir de 14 dias do fim o log do relay e o monitor avisam em vermelho. Um certificado vencido para todos os PCs e contêineres: nada cai para texto claro.

6. **O monitor no seu notebook** (`shutup-and-run monitor on`): em **Relays de internet**, "+ Adicionar relay" com `relay.seudominio.com:7000`, **TLS** marcado, o token do operador (`RELAY_ADMIN_TOKEN`), o token dos PCs (`RELAY_TOKEN`) e, como proxy para os contêineres, `relay.seudominio.com:8080` (vazio preenche). A lista dos PCs aparece na mesma página dos seus servidores com contêineres.

7. **Os clientes**, de dois jeitos:
   - **Convite público** (o botão do relay): uma linha `sars://relay.seudominio.com:7000`, sem senha e sem token, que pode ir no seu site, num README ou para a IA do cliente. Quem rodar empresta a internet; o PC cria a própria senha e aparece no monitor **aguardando aprovação**. Nenhum contêiner o usa antes de você **Aprovar**: aí a senha dele vai para Valores (`INTERNET_<ID>`) e ele entra no env como qualquer outro.
   - **+ Novo PC**: você escolhe o id (o apelido do cliente, `ajus`) e o grupo; a linha (`sars://ajus:SENHA@relay.seudominio.com:7000?token=...`) leva a senha e o token dos PCs e já entra aprovada. É o jeito para um grupo de PCs com uma senha só (`vm-1+vm-2`, failover). **Copiar mensagem para o cliente** leva a linha com o que ela faz e o link para [INTERNET-CLIENTE.pt-BR.md](INTERNET-CLIENTE.pt-BR.md). O último tipo de máquina, **Um contêiner em outro lugar**, mostra `EGRESS_PROXY_URL=https://ajus:SENHA@relay.seudominio.com:8080`, para o segredo de uma tarefa fora do monitor.

8. **Os contêineres, em qualquer lugar.** Uma variável basta: `EGRESS_PROXY_URL=https://ID:SENHA@relay.seudominio.com:8080` (a imagem [rpa-worker-selenium](https://github.com/nailtongomes/rpa-worker-selenium), amd64 e arm64, faz Python, Chrome, Firefox e Java saírem por ela, ou para antes de rodar se o PC não estiver lá: testado no CI desta versão), ou `HTTPS_PROXY` com o mesmo valor para outras imagens (curl, requests e httpx a aceitam direto). Num servidor que o monitor empurra, **Env para contêineres** escreve as quatro com `{{kv.INTERNET_GRUPO}}`, e o monitor troca pela senha ao empurrar. Num job seu que sobe contêineres numa máquina dedicada e, sem vaga, em serverless de qualquer provedor (Fargate, Cloud Run, Azure Container Apps), é a mesma variável, tirada do seu cofre de segredos: sem VPN, sem IP fixo, sem configuração no relay. Um contêiner na própria VPS do relay usa o mesmo nome com `extra_hosts: ["relay.seudominio.com:host-gateway"]`, e o tráfego não sai da máquina. O Chrome sozinho não faz login em proxy: use o repassador da imagem, Playwright, Puppeteer ou SeleniumBase ([INTERNET.md](INTERNET.md#chromium-and-selenium-the-proxys-login)).

9. **O dia a dia** está em [Abuso: observar, suspender, liberar](#abuso-observar-suspender-liberar) e [Atualizar, trocar senhas e remover](#atualizar-trocar-senhas-e-remover).

**Vindo da 0.2.45** (relay sem TLS): atualize o relay com os arquivos acima (o `RELAY_TOKEN` antigo pode continuar como token dos PCs; crie o `RELAY_ADMIN_TOKEN`), edite o relay no monitor (TLS, os dois tokens) e mande a cada PC uma linha nova do monitor (**+ Novo PC** com o mesmo id e grupo mantém a senha): um PC da 0.2.45 não fala TLS. Para rede privada ou teste, sem TLS, há o `compose.dev.yml` (`--plain`, dito no log).

## O tamanho do servidor

- Uma VPS Ubuntu pequena basta: numa rajada de 2000 conexões o relay usou 68 MB e menos de um segundo de processador, e 110 MB e 2,5 s com TLS ([SIZING.md](SIZING.md#the-relay)) ([INTERNET.md, "How many at once"](INTERNET.md#how-many-at-once)). Com o worker junto, o que as suas tarefas precisarem. O limite de verdade são as 140 conexões de cada PC e o upload de cada casa.
- Dê ao relay um **nome DNS** (`relay.seudominio.com`) e convide os PCs com ele, não com o IP: para levar o relay a outra máquina, basta copiar o compose e o `.env` e apontar o nome para ela. Nenhum PC precisa ser convidado de novo.
- O que pesa é a **banda**: todo o tráfego que as tarefas fazem pelos clientes passa pelo servidor. Com as tarefas no mesmo servidor, cada byte passa uma vez (do PC para o relay); o trecho relay → tarefa é local.
- Um PC de cliente atende bem algumas tarefas ao mesmo tempo. O limite é o **upload da internet do cliente**: tudo que os sites mandam entra no PC e sai de novo para o relay.

## Montar, passo a passo

1. **Um servidor Linux com IP público** (uma VPS serve; para o jeito *a* ou *b* abaixo, com Docker). No painel do provedor, libere a porta **7000/TCP** de entrada. Se ele usa `ufw`, a linha sem Docker abre a 7000 nele; com Docker, o Docker já publica a porta.

2. **O worker, se as tarefas vão rodar neste servidor** (antes do relay, para o Docker já existir):

   ```bash
   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/voce/seu-robo bash
   ```

3. **O relay**, de um destes jeitos (escolha um):

   **a) Docker Compose com TLS** (o recomendado, a imagem [`ghcr.io/nailtongomes/shutup-and-run-relay`](https://github.com/nailtongomes/shutup-and-run/pkgs/container/shutup-and-run-relay), uns 20 MB, amd64 e arm64): a [Produção numa VPS](#produção-numa-vps-do-zero-docker-cloudflare-caddy) acima, com o certificado do Let's Encrypt emitido e renovado pelo compose. Num `docker compose` que você já tem, copie os serviços `relay` e `certbot` e o volume `letsencrypt` de [examples/relay/compose.yml](../examples/relay/compose.yml), o `certbot.sh` e as variáveis do `.env.example`.

   **b) Sem TLS, numa rede privada ou para um teste** (uma VPN, a bridge do Docker): [examples/relay/compose.dev.yml](../examples/relay/compose.dev.yml), ou

   ```bash
   docker run -d --name relay --restart unless-stopped --init --ulimit nofile=65536 \
     -p 127.0.0.1:7000:7000 -p 172.17.0.1:8080:8080 \
     -e SHUTUP_AND_RUN_RELAY_PLAIN=1 -e SHUTUP_AND_RUN_RELAY_TOKEN="$TOKEN" \
     ghcr.io/nailtongomes/shutup-and-run-relay:0.2.57
   ```

   O relay diz `PLAIN: no TLS` na primeira linha do log: senhas e tokens passam em claro. Sem certificado e sem `PLAIN` ele não sobe. Os PCs entram com `sar://` e os contêineres usam `http://`.

   **c) Sem Docker, em uma linha** (serviço systemd `shutup-and-run-relay`), com o certificado que você já tem no host (de um certbot seu, por exemplo):

   ```bash
   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo SHUTUP_AND_RUN_RELAY_SERVER=1 \
     SHUTUP_AND_RUN_RELAY_TLS_CERT=/etc/letsencrypt/live/relay.seudominio.com/fullchain.pem \
     SHUTUP_AND_RUN_RELAY_TLS_KEY=/etc/letsencrypt/live/relay.seudominio.com/privkey.pem bash
   ```

   Ela cria os dois tokens (`/etc/shutup-and-run/relay_token`, dos PCs, e `relay_admin_token`, do monitor), o serviço (volta sozinho depois de um reinício ou de uma queda) e imprime o que passar aos clientes. Sem as duas variáveis do certificado, roda `--plain` e avisa. Os tokens aparecem só com `SHUTUP_AND_RUN_SHOW_TOKEN=1`; senão, `sudo cat`. Depois de uma renovação, `sudo systemctl kill -s HUP shutup-and-run-relay` lê o certificado novo na hora (senão, em até 10 minutos).

   **Mais simples, com o monitor no seu PC** (`shutup-and-run monitor on`, 0.2.41): em **Relays de internet**, "+ Adicionar relay" com `relay.seudominio.com:7000`, TLS marcado e os dois tokens. A página passa a listar os PCs (lidos na própria porta 7000, com o token): conectado há quanto tempo ou **fora há quanto tempo**, de qual endereço, quantas conexões e quantos contêineres usam cada um. Um PC que cai aparece em vermelho no título do cartão e na aba (`(1)`) em cerca de 30 s. Em **+ Novo PC**, o monitor gera a senha, guarda em Valores e mostra uma linha só para colar na máquina (Windows, VM Windows sem login, Android ou Linux). **Copiar mensagem para o cliente** leva a linha com o que ela faz, onde colar e como pausar, e o link para [INTERNET-CLIENTE.pt-BR.md](INTERNET-CLIENTE.pt-BR.md), escrito para o cliente ou para o assistente de IA dele. O id do PC é o apelido do cliente no relay (`ajus`): quantos contêineres quiser usam o mesmo login ao mesmo tempo, até 140 conexões juntas. **Env para contêineres** monta o `HTTPS_PROXY` com os PCs na ordem que você marcar, sem a senha à vista (`{{kv.INTERNET_GRUPO}}`). Os passos 4 e 5 abaixo são a forma manual. Para atualizar o monitor no Windows, rode `shutup-and-run monitor on` de novo: desde a 0.2.43 ele encerra o monitor que está rodando, põe a versão nova no lugar e confirma `monitor 0.2.43 running`; a linha de instalação do Windows já faz isso quando o monitor está instalado.

4. **O login de cada cliente.** O seu backend escolhe um id e uma senha por PC (a senha com 16 a 128 letras, números, `-`, `_` ou `.`), por exemplo:

   ```bash
   echo "pc-cliente-01:$(head -c 18 /dev/urandom | base64 | tr -d '/+=')"
   ```

   e guarda junto com o cliente. Assim nada precisa voltar do PC.

5. **No PC do cliente** (ele, ou a IA dele, num PowerShell comum, sem administrador):

   ```powershell
   $env:SHUTUP_AND_RUN_JOIN = "sars://pc-cliente-01:A_SENHA@relay.seudominio.com:7000?token=O_TOKEN_DOS_PCS"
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
   "env": {"HTTPS_PROXY": "https://pc-cliente-01:A_SENHA@relay.seudominio.com:8080",
           "HTTP_PROXY": "https://pc-cliente-01:A_SENHA@relay.seudominio.com:8080"}
   ```

   Antes de uma tarefa longa, veja se o PC está lá: `curl https://pc-cliente-01:A_SENHA@relay.seudominio.com:8080/status` responde `"connected":true`. Código para requests, Selenium, Playwright, Puppeteer, Node e n8n: [INTERNET.md, Examples](INTERNET.md#examples-curl-requests-selenium-playwright-puppeteer-node-n8n).

   Todos os PCs de uma vez, com o token do operador: `curl -s -H "Authorization: Bearer $RELAY_ADMIN_TOKEN" https://relay.seudominio.com:7000/pcs` lista id, se está conectado, conexões abertas agora e bytes desde que o relay subiu (nunca senha nem endereço).

   Da internet (0.2.41), o mesmo `GET /pcs` responde também na porta 7000, a dos PCs, com o token do operador: é por ali que o monitor no seu PC lê a lista, sem abrir porta nova.

   **Se uma internet cair, outra assume** (0.2.41): PCs com a mesma senha entram num login só, na ordem de preferência, `vm-1+vm-2+celular`:

   ```json
   "env": {"HTTPS_PROXY": "https://vm-1+vm-2+celular:A_SENHA@relay.seudominio.com:8080"}
   ```

   Cada conexão nova sai pelo primeiro da lista que está conectado e tem vaga; enquanto o vm-1 estiver de pé, o IP é sempre o dele. Uma conexão já aberta fica no PC dela e termina com ele: o site vê o IP mudar na troca. `/status` com esse login diz qual está em uso (`"using"`). Desde a 0.2.42, quando a internet de uma casa cai, a primeira conexão espera 3 s e passa para o próximo PC, e as seguintes já vão direto (antes eram uns 35 s de `502`). Numa rajada, as conexões esperam o primeiro PC repor as suas em vez de vazar para o celular enquanto ele ainda tem vaga. Desde a 0.2.43, um PC pausado pelo cliente (ou na bateria, numa apresentação, numa rede limitada) aparece no monitor em amarelo, "em espera", com o motivo e a hora em que volta, e não como fora; a coluna de versão mostra quem precisa rodar a linha de novo; e um PC que estava desligado quando o relay reiniciou continua na lista como fora. Atualize o relay antes dos PCs.

## A URL de poll diz onde está o relay

Para não passar endereço, token e login a cada cliente, o seu backend pode responder isso. Quando a pessoa liga a internet com `SHUTUP_AND_RUN_LEND_INTERNET=1` (ou `shutup-and-run internet on --discover URL`), o PC faz **um** `POST` na sua URL de poll:

```json
{"worker": "DESK-07", "os": "windows", "arch": "x86_64", "version": "0.2.28", "lend": "internet"}
```

com `Authorization: Bearer <token do poll>` quando o cliente tem um. O `"lend": "internet"` diferencia do poll de tarefas. Responda `200`:

```json
{"relay": "relay.seudominio.com:7000", "tls": true, "token": "O_TOKEN_DOS_PCS", "login": "pc-cliente-01:A_SENHA"}
```

- `relay` é obrigatório; `tls: true` para um relay com certificado (0.2.46; deixe de fora só com `--plain`); `token`, o dos PCs (nunca o do operador); `login`, o que o backend escolheu para esse PC (guarde-o: é o que as tarefas usam).
- Qualquer outra resposta, e o PC não liga nada e diz o motivo.
- É perguntado uma vez, quando a pessoa liga. Para mudar o relay, a linha de instalação roda de novo.
- O contrato completo: [INTEGRATION-CONTRACT.md, Internet discovery](INTEGRATION-CONTRACT.md#internet-discovery).

**Sem escrever backend: n8n neste servidor.** O fluxo [examples/n8n/worker-orchestrator.json](../examples/n8n/worker-orchestrator.json) já é uma URL de poll (aprovação de PCs, fila, callbacks) e responde também a descoberta: gera e guarda um login por PC e devolve relay, token e login. Para mandar uma tarefa pela internet de um PC, enfileire com `"via_internet": "ID_DO_PC"`: o fluxo põe o `HTTPS_PROXY` daquele PC na tarefa e a entrega ao worker deste servidor. Passo a passo em [examples/n8n/README.md, "Internet sharing"](../examples/n8n/README.md#9-internet-sharing).

## O teste de dois minutos

Com um PC conectado (passo 5), no servidor:

```bash
curl -s https://api.ipify.org; echo        # o IP do servidor
docker run --rm --add-host relay.seudominio.com:host-gateway curlimages/curl -s \
  -x https://pc-cliente-01:A_SENHA@relay.seudominio.com:8080 https://api.ipify.org; echo
                                           # o IP da casa do cliente
docker compose logs relay | tail -20       # "PC pc-cliente-01 connected", uma linha por pedido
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

- **Atualizar:** com Docker, troque a versão na linha `image:` do compose e rode `docker compose up -d` (com `docker run`, recrie o container com a tag nova). Sem Docker, `sudo shutup-and-run upgrade` (0.2.62): baixa a versão nova, reinicia o relay (e o compartilhamento de internet, se houver) no binário novo e não instala worker nem Docker; `upgrade --check` só diz se há versão nova. Antes da 0.2.62, rode de novo a linha do relay (ou a do worker: ela reinicia o relay no binário novo). A ordem: o relay, depois o monitor (`shutup-and-run monitor on` no notebook, que confirma `monitor X running`), depois os PCs, quando quiserem: a coluna de versão do monitor mostra em amarelo quem está atrás, e o cliente roda a linha dele de novo. Um PC reconecta sozinho em segundos quando o relay reinicia.
- **Trocar a senha de um PC ou de um grupo** (vazou, ou você quer cortar quem a tem): no monitor, apague o valor `INTERNET_GRUPO` em Valores e faça "+ Novo PC" com o mesmo id e grupo; sai uma senha nova e uma linha nova, que o cliente roda. Um PC do convite público troca a dele quando o cliente roda `shutup-and-run internet off --forget` e a linha pública de novo (ele volta com outro id); aí **Aprovar** o novo, e **Esquecer** o velho. A partir daí, os contêineres com a senha antiga recebem `407` e os novos usam o valor novo; troque também o segredo das tarefas fora do monitor (a `EGRESS_PROXY_URL` do Fargate).
- **Parar de usar um PC** sem depender do cliente: **Suspender** no monitor (nenhuma conexão sai por ele, com qualquer senha), e **Esquecer** se for de vez. Ele continua conectado ao relay sem uso até o cliente rodar `shutup-and-run internet off`.
- **Trocar o token do relay** (só se ele vazou): um token novo no `.env`, `docker compose up -d` e o token novo no relay do monitor (Editar). Os PCs de convite privado caem e cada um roda uma linha nova de "+ Novo PC"; os do convite público não usam o token e continuam.
- **Cópia do monitor:** em **Salvar snapshot**, com uma senha, sai um arquivo com relays, tokens e valores; guarde-o fora do notebook. É a única coisa a guardar: o relay não guarda nada.
- **Remover:** `docker compose down` na pasta do relay (ou `docker rm -f relay`); sem Docker, `curl -fsSL .../install.sh | sudo bash -s -- --uninstall` tira o worker e o relay (com `--purge`, também a configuração e o token).

## O monitor no mesmo servidor, como painel web (0.2.56; telas e permissões 0.2.57)

O monitor também roda nesta VPS, atrás do seu Caddy, para você abrir de qualquer lugar e dar a um cliente um link que mostra as tarefas em execução de um servidor, com o que você marcar: o log, ver a tela, controlar a tela, cancelar. Tudo está em [MONITOR-WEB.md](MONITOR-WEB.md); o essencial:

```bash
mkdir monitor && cd monitor
curl -fsSLO https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/monitor/compose.yml
docker compose up -d
docker compose exec monitor /shutup-and-run monitor web-credential --dir /data
```

A última linha mostra a credencial de administrador uma vez só: guarde-a no gerenciador de senhas. Rodar de novo troca a credencial e derruba quem estiver logado. No Caddyfile, duas linhas com o seu nome (`monitor.seudominio` aponta para esta máquina; na Cloudflare, "só DNS" ou com proxy, tanto faz):

```
monitor.seudominio {
	reverse_proxy 127.0.0.1:8789
}

screen.seudominio {
	reverse_proxy 127.0.0.1:8790
}
```

O segundo bloco é para a tela das tarefas, num nome só dela (nunca o do painel: a página do noVNC vem do contêiner da tarefa). Diga esse nome ao compose e suba de novo:

```bash
echo 'MONITOR_SCREEN_URL=https://screen.seudominio' > .env
docker compose up -d
```

Entre em `https://monitor.seudominio/`, **Restaurar snapshot** com o arquivo salvo no monitor do notebook, e pronto. Os links de clientes ficam em **Links de clientes e acessos** no topo: escolha o servidor, o nome do cliente, quantos dias vale (0 = até girar) e o que ele permite (ver o log, ver a tela, controlar a tela, cancelar), copie o link na hora (ele não aparece de novo) e mande. As permissões ficam no painel, não no link: mudar as marcações vale no próximo pedido do cliente, sem link novo, e uma tela aberta que perdeu a permissão fecha em segundos. Com só "ver a tela", o painel descarta mouse, teclado e área de transferência antes de chegar à tarefa; não depende do navegador do cliente. **Girar** faz um link novo e o antigo para na próxima vez que o cliente atualizar; **Revogar** encerra. Cada acesso (entradas, links abertos, visitas e ações) fica 30 dias na lista **Acessos**, com hora, endereço e navegador.

Com cloudflared na frente do Caddy (túnel → Caddy → painel), ponha no topo do Caddyfile `{ servers { trusted_proxies static private_ranges } }`; sem isso o Caddy troca o `X-Forwarded-For` e o log mostra o endereço do cloudflared para todo mundo. Dez tentativas erradas de um endereço em 15 minutos fazem as erradas esperarem; a credencial certa e um link válido sempre entram, então ninguém trava o seu acesso errando de propósito. Um link que mostra log mostra tudo o que as tarefas daquele servidor imprimem: dê a um cliente o link de um servidor só dele.

Os servidores pelo relay (`https://RELAY:7000/s/ID`) funcionam igual; um servidor que você alcança por um IP da sua rede não responde daqui, e precisa de um reach antes (**+ Novo servidor**). Se o container não alcançar o endereço público do próprio relay, descomente o `extra_hosts` do compose com o nome do relay. Você também assume o controle de uma tarefa pelo painel (**Assumir controle**), na mesma tela, ao mesmo tempo que o cliente se ele puder. Tamanho: cerca de 15 a 30 MiB e poucos por cento de um núcleo para 32 servidores e 200 clientes olhando ([SIZING.md](SIZING.md#the-web-panel)); o compose reserva 256 MiB.

**Área de trabalho de uma VM Windows (0.3.12).** Um servidor Windows seu (sem WSL) pode mostrar a área de trabalho no painel web, para assistir ou controlar, sem AnyDesk e sem porta aberta. No monitor, **+ Novo servidor**, marque Windows e a área de trabalho, e rode a linha no PowerShell da VM. Ela instala o TightVNC preso à própria máquina. Precisa de `MONITOR_SCREEN_URL` no painel e de logon automático na VM. É só do administrador: nenhum link de cliente a abre. Detalhes e limites: [SERVER.md](SERVER.md#its-desktop-on-the-web-panel-0312).

**Sinais de vida (0.2.65).** Para scripts em máquinas que você não controla (um contêiner em outro lugar, a VM Windows de um cliente, uma tarefa agendada), uma linha no fim do script chama a rota pública `/beat` do painel, e a página **Sinais de vida** (`/beats`) mostra, por script e máquina, quando deu sinal pela última vez, a hora e a contagem de cada evento, o estado (em dia, atrasado, silencioso, falhou) e a origem:

```bash
curl -fsS -m 10 "https://monitor.seudominio/beat?script=coleta-nf&machine=$(hostname)&event=cadastro&count=12"
```
```powershell
Invoke-RestMethod -TimeoutSec 10 "https://monitor.seudominio/beat?script=coleta-nf&machine=$env:COMPUTERNAME&event=cadastro&count=12"
```

Sem senha, de propósito; o que segura são limites (60 pedidos por minuto por endereço, um sinal a cada 10 s por script, 20 scripts novos por hora por endereço, 1000 no total) e nenhum texto livre. O que fica 45 dias sem sinal é esquecido. Em `/beats`, **Ligar** faz um link secreto `/b/...` com tudo em JSON, por nome e sem endereços, para um fluxo do n8n ou uma IA. Detalhes em [MONITOR-WEB.md](MONITOR-WEB.md#signs-of-life-from-scripts-elsewhere-0265).

**Link para acompanhar uma execução (0.2.66).** Para quem acompanha uma execução de um robô com tela (o `rpa-worker-selenium`), sem fazer link de cliente: ponha `{watch}` no env de um envio feito pelo painel (só no env, 0.3.0: no `command` ele apareceria em `ps` e `docker inspect`), e cada tarefa recebe um link só dela, `https://monitor.seudominio/w/...`, que mostra a tela, só leitura, enquanto ela roda.

```json
{
  "image": "ghcr.io/nailtongomes/rpa-worker-selenium",
  "job_key": "coleta-nf-{run}-{i}",
  "env": { "WATCH_URL": "{watch}" }
}
```

O script lê `WATCH_URL` do env e manda para quem acompanha. Antes de a tarefa começar a página espera e tenta de novo sozinha; quando ela termina, o link responde que terminou e a tela aberta fecha. Precisa de `job_key` (com `{run}`, nova a cada envio), sem `repeat`, do nome das telas (`MONITOR_SCREEN_URL`) e do `screen_view` do servidor. Um envio do n8n direto ao servidor não ganha link. Quem tiver o link vê a tela até o fim, dados de cliente inclusive: trate como segredo. Em **Links de clientes e acessos** ficam os links abertos, com **Encerrar**. Detalhes em [MONITOR-WEB.md](MONITOR-WEB.md#a-link-to-watch-one-run-0266).

**Nome de cada tarefa (0.2.67).** Ponha `COMPUTERNAME` no env do envio (`"env": {"COMPUTERNAME": "Robô NF 3"}`) e o servidor guarda esse valor como o nome da tarefa: o monitor mostra o nome acima da `job_key`, e o link do cliente mostra o nome, ou a `job_key` quando não há nome. Vale também para envios do n8n direto ao servidor. Só ficam letras, números, espaços e `. _ - : # / ( ) @ +`, até 64 caracteres. Nenhuma outra variável do env aparece. O cartão de links de acompanhamento mostra quando cada link abriu a tela pela última vez, de celular ou computador, e quantas telas dele estão abertas agora.

**Encerradas no monitor (0.2.67).** O cartão filtra por período, motivo e imagem, ordena clicando no cabeçalho, busca ao clicar numa `job_key` ou imagem, e mostra numa linha a taxa de sucesso, a mediana, o p90 e o maior pico de memória. O botão **CSV (até 2000)** pede na hora as últimas 2000 ao servidor (500 num servidor anterior ao 0.2.67) e baixa com os filtros do cartão.

## Tarefas em outro servidor

Com o compose de produção, nada a fazer: o proxy em `relay.seudominio.com:8080` atende qualquer endereço com o login de um PC (`RELAY_PROXY_FROM=any`). Um contêiner na AWS, no Google, numa VPS de outro provedor ou no seu PC usa `https://ID:SENHA@relay.seudominio.com:8080`.

O que custa: com TLS (0.2.46) a senha do proxy e o nome dos sites passam cifrados até o relay, mas quem tiver uma senha usa aquele PC de onde estiver. Por isso o monitor mostra muitos endereços num PC só, portas incomuns e tentativas de senha, e suspende um PC com um clique.

Para fechar mais, quando quiser:

- **Só alguns IPs:** `RELAY_PROXY_FROM=198.51.100.20,198.51.100.32/28` no `.env` (os IPs de saída das suas tarefas, como o Elastic IP de um NAT Gateway). Os endereços privados (os contêineres desta VPS, as redes do Docker, uma VPN) continuam aceitos; qualquer outro recebe `403`, contado no log uma vez por minuto.
- **Só esta VPS e uma VPN:** `RELAY_PROXY_FROM=` (vazio) e, no compose, `"172.17.0.1:8080:8080"` (ou o endereço da VPN, `100.64.0.5:8080:8080`) no lugar de `"8080:8080"`. Sem Docker, `SHUTUP_AND_RUN_RELAY_PROXY=100.64.0.5:8080` na linha do relay.
- **Sem convite público:** `RELAY_PUBLIC=0`; só entram PCs com o token.
## Quando algo não funciona

| O que acontece | Por quê, e o que fazer |
| --- | --- |
| O PC diz `INTERNET_RELAY_CERTIFICATE` | O PC não confiou no certificado: o convite usa o IP em vez do nome, o relógio do PC está errado, o certificado venceu (a renovação parou: `docker compose logs certbot`) ou é autoassinado sem `pin`. Ele nunca cai para texto claro. |
| O relay não sobe e diz `no certificate` ou `two tokens` | Falta o certificado (`RELAY_DOMAIN`, o `certbot` ainda emitindo) ou `--plain`; com TLS, `RELAY_TOKEN` e `RELAY_ADMIN_TOKEN`, diferentes. |
| O monitor diz que o relay recusou o token | Com TLS, o token do relay no monitor é o `RELAY_ADMIN_TOKEN`; o `RELAY_TOKEN` não abre a lista. |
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

Tudo com o relay em TLS, sem cair para texto claro; o token do operador só no monitor, o dos PCs nos convites privados; cada PC com a sua senha; nenhum PC do convite público usado sem a sua aprovação; os sinais de abuso no monitor, com suspensão em um clique. Os riscos que ficam e os próximos passos estão em [INTERNET.md, Risks](INTERNET.md#risks-and-what-is-left-out).

## Automações no monitor (0.3.3)

Abra **Automações** para filtrar a frota por tarefa, imagem, cliente, etiqueta,
servidor, estado ou aviso. O navegador memoriza as seções abertas e fechadas.
Em **Gerenciar**, consulte as últimas 20 execuções e seus logs, altere cliente,
etiquetas, ambiente e agenda ou pause a recorrência. A execução atual termina
normalmente. A pausa sem data permanece até a retomada. A data informada usa
o fuso do navegador. Ao retomar, um intervalo em espera fica disponível
imediatamente. O cron segue o próximo horário futuro do servidor.

A edição mantém o tipo de agenda. A prévia mostra os próximos três horários
com o deslocamento informado pelo servidor ou, se indisponível, o do monitor.
A taxa de sucesso e a média usam execuções concluídas iniciadas nas últimas
24 horas. O resumo administrativo em `/api/automations` indica atrasos acima
de cinco minutos, três falhas seguidas, ausência de sucesso em um dia com
execuções concluídas, duração acima do triplo da média e dados desatualizados.

Para duplicar, selecione o destino e revise o rascunho. Também é possível
exportar e importar um [arquivo JSON](schemas/examples/automation.json).
Os metadados ficam no arquivo. Valores das variáveis, comando e callback
precisam ser configurados no destino. Confira a imagem, a chave da tarefa e as
credenciais do cliente antes de confirmar o envio. Importar não inicia tarefas.
