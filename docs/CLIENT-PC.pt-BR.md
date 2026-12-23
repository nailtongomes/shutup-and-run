# O worker no PC de um cliente

[English](CLIENT-PC.md) · [Toda a documentação](README.pt-BR.md)

Como se empresta uma máquina que outra pessoa usa, o que protege o trabalho dela e o que ela vê. A instalação no Windows está em [WINDOWS.md](WINDOWS.md); respostas curtas, no [FAQ](FAQ.pt-BR.md).

**Conteúdo:** [Formas de emprestar um PC](#formas-de-emprestar-um-pc) · [Protegendo o PC](#protegendo-o-pc) · [A página local](#a-página-local) · [Saída dos jobs](#saída-dos-jobs) · [Containers gerenciados](#containers-gerenciados) · [Repasse de certificado](#repasse-de-certificado-opcional)

## Formas de emprestar um PC

| Modo | Para | O cliente (ou a IA dele) | Você |
| --- | --- | --- | --- |
| **Containers, por pull** | Um PC com WSL2 e folga (`shutup-and-run fit` diz `both`) | A linha de instalação com a sua URL de poll. Nada para abrir no PC | Responde o poll com uma tarefa ([contrato](INTEGRATION-CONTRACT.md#3-poll)) |
| **Containers, por push** | Um servidor Linux seu, que você alcança | `install.sh` | `POST /v1/jobs` com o token. Não serve para PC de cliente atrás de roteador |
| **Containers gerenciados** | Uma máquina que roda os próprios containers, sem URL | `managed apply` uma vez | Nada ([containers gerenciados](CLIENT-PC.pt-BR.md#containers-gerenciados)) |
| **Só a internet** | Um PC fraco, ou sem WSL2 (`fit` diz `internet`) | A linha de instalação com o seu relay, ou `SHUTUP_AND_RUN_LEND_INTERNET=1` e a sua URL de poll diz onde ele está | Um relay: um `docker run` ou uma linha ([seu servidor](SERVIDOR.pt-BR.md)). Suas tarefas, em qualquer lugar, usam `HTTPS_PROXY` ([exemplos](INTERNET.md#examples-curl-requests-selenium-playwright-puppeteer-node-n8n)) |
| **Os dois** | Um PC que roda containers e empresta a conexão para as suas outras máquinas | A linha de instalação com a URL de poll e `SHUTUP_AND_RUN_LEND_INTERNET=1` | Os dois acima; uma tarefa que não cabe no PC vai para o seu servidor e sai pela conexão do PC |

Os passos de um agente de IA para todos eles: [docs/FOR-AGENTS.md](FOR-AGENTS.md#a-task-from-the-operator-run-it-here-lend-the-internet-or-both).

## Protegendo o PC

O trabalho interativo do cliente tem prioridade sobre a vazão de jobs. Num PC compartilhado, estas camadas garantem isso:

| Camada | Padrão do `shared-pc` | Onde se ajusta |
| --- | --- | --- |
| A VM do WSL2 (só Windows) | cerca de 40% da RAM, metade dos processadores lógicos | `%UserProfile%\.wslconfig`, por `shutup-and-run wsl limits` |
| Cada job | 1 CPU, 1,5 GiB de memória, sem swap além disso | `max_job_cpus`, `max_job_memory` |
| Jobs ao mesmo tempo | 1 | `max_slots` |
| Iniciar um job | só com 1,5 GiB de memória e 5 GiB de disco livres | `min_free_memory`, `min_free_disk` |
| Jobs ao mesmo tempo, pela memória | os limites de memória dos jobs em execução, mais o do novo, dentro da memória da máquina menos `min_free_memory` (`JOBS_MEMORY_COMMITTED`) | `max_job_memory`, `min_free_memory` |
| Iniciar um job (Windows, opcional) | só depois de o PC ficar N segundos sem uso; desligado por padrão | `min_idle_secs` |
| Iniciar um job, quando (opcional) | só dentro do horário em que a máquina é emprestada, como `mon-fri 19-07; sat,sun`; a qualquer hora por padrão | `lend_hours` |
| Iniciar um job (Windows) | não na bateria abaixo de 60%, não enquanto a pessoa apresenta ou tem um programa em tela cheia; na bateria acima de 60% os jobs começam e a página avisa | não é configurável |
| Iniciar um job (Windows) | não numa rede limitada (o roteador do celular, um plano móvel), a menos que quem usa o PC aceite gastar esses dados | `lend_on_metered` |
| Iniciar um job (Windows) | não durante uma apresentação ou tela cheia, a menos que seja uma máquina sem ninguém à frente (uma máquina virtual) | `lend_on_presenting` |
| Iniciar um job, a segurança do computador | nunca com memória, disco ou processador em nível crítico; num computador pequeno ou ocupado, só depois que o dono autorizar | não é configurável; o dono decide na página local |

- Quem aplica os limites é o Docker (`NanoCpus`, `Memory`, `MemorySwap`), num job de push e num de pull. Tarefa que não informa `cpu` ou `memory` recebe o limite da máquina; a que informa menos recebe o que pediu; a que informa mais é recusada, com o limite na resposta.
- Fora de `lend_hours`, na bateria abaixo de 60%, enquanto a pessoa apresenta ou tem um programa em tela cheia, ou numa rede limitada, um push recebe `503` `not lending now` e um worker em pull não pede trabalho. Um job que já está rodando continua em todos os casos.
- Enquanto faltar memória ou disco, um push recebe `503` `insufficient resources` e um worker em pull simplesmente não pede trabalho, então nenhuma tarefa é retirada da fila e depois descartada. Ele volta sozinho. O `status` mostra `waiting_for`.
- Antes de cada job o worker também avalia o computador em si, no Windows o PC e não só a VM do WSL2: **saudável**, **alerta** ou **bloqueado**. Bloqueado (menos de 10% de memória ou 2 GiB de disco, processadores saturados, uma leitura que não pôde ser feita, três jobs mortos por memória em meia hora) não inicia nada, responde um push com `503` `blocked for safety` e passa sozinho. Um alerta (menos de 7 GiB de memória, então um PC vendido com 8 GB não é pequeno, ou 2 processadores ou menos, memória abaixo de 20%, processadores ocupados) só inicia um job depois que o dono do computador leu os riscos e disse sim, uma vez, na página local ou com `shutup-and-run safety authorize` em um terminal; até lá um push recebe `503` `authorization required`. Quando o dono já concordou no contrato, quem instala registra esse consentimento na própria máquina com `shutup-and-run wsl install --owner-consent` (ou `shutup-and-run safety authorize --owner-consent`), e o PC fica pronto na hora. Nenhuma chave de config ou campo da API diz sim, e o sim nunca libera um bloqueio. `shutup-and-run safety` mostra o estado; um job morto por memória é informado como tal (`oom_killed`). Os limiares e o que não é coberto estão em [docs/WINDOWS.md](WINDOWS.md#sharing-the-pc).
- Onde o serviço enxerga menos de 3 GiB, os dois valores de memória são a metade do que ele enxerga, para um PC pequeno não receber um job que não aguenta. Um PC de 8 GiB dá ao WSL2 cerca de 3,2 GiB, que comporta o 1,5 GiB inteiro. O doctor, o `status`, o `config show` e a página local dizem de onde veio cada valor: `(default of the profile shared-pc)` (na página, "padrão do perfil shared-pc"), ou `(half of this machine's memory: it has less than 3.0 GiB)` ("metade da memória desta máquina"); um valor que a config define não tem nota.
- O perfil `shared-pc` é o padrão no Windows, inclusive para um worker instalado antes da 0.2.6. Num desktop Linux: `shutup-and-run config set resource_profile shared-pc --apply`. Um servidor Linux não muda, a menos que você configure.
- O `.wslconfig` é do usuário e vale para todas as distribuições WSL2. A instalação só o escreve quando ele não existe e o PC não tem outra distribuição. Um arquivo existente só muda com `shutup-and-run wsl limits --apply`, que preserva todas as outras linhas e guarda um backup. A mudança vale quando o WSL reinicia; este programa nunca roda `wsl --shutdown`.

```
shutup-and-run status --json          # "limits" em vigor, e "waiting_for"
shutup-and-run doctor                 # a linha "resources"; no Windows também "wsl-limits"
shutup-and-run config set max_job_memory 1g --apply
shutup-and-run wsl limits             # Windows: o PC, o orçamento, o que o .wslconfig diz
```

**Isso reduz o risco; não elimina.** A memória livre é medida dentro da VM do WSL2, o que não é o mesmo que memória livre no Windows, e só no momento em que o job inicia. O uso de disco e de rede de um job não é limitado. Não há detecção de ociosidade, nem daemon de monitoramento, e um job em execução nunca é interrompido para abrir espaço. O PC ainda pode ficar lento. O botão de pausa na página local, ou `shutup-and-run pause`, é como a pessoa no PC diz "agora não"; ele também pausa por 1 hora, 3 horas ou pelo resto do dia (`pause --for 2h`, `--for day`, `--until 08:00`) e volta a aceitar sozinho. Mais: [docs/WINDOWS.md](WINDOWS.md#sharing-the-pc).

## A página local

Com `status_page = true` (a instalação no Windows liga; a do Linux não), o serviço responde a um navegador **na própria máquina** em `http://127.0.0.1:8787/`, o endereço de `listen`. No Windows a instalação põe um atalho `shutup-and-run` para ela na área de trabalho.

![A página local de um worker rodando uma tarefa: o estado no topo, os dados, as últimas tarefas com os logs](screenshots/pt-status.png)

As outras páginas:

| Esperando o dono | Tarefas e logs |
| --- | --- |
| ![Um PC pequeno espera a autorização do dono; o risco e o botão para decidir ficam no topo](screenshots/pt-authorization.png) | ![Tarefas e logs: cada tarefa com status, início, duração, código de saída e log](screenshots/pt-jobs.png) |
| **Configuração avançada** | **Tema escuro** |
| ![Configuração avançada: agrupada, cada campo com a ajuda, campos protegidos marcados](screenshots/pt-advanced.png) | ![A página de status no tema escuro](screenshots/pt-dark.png) |

<img src="screenshots/pt-phone.png" alt="A página de status num celular" width="260" align="right">

Ela segue o tema claro ou escuro do sistema e funciona no celular, sem rede: um CSS só dentro do binário, sem fonte, sem framework. Os horários aparecem no fuso do próprio computador.

<br clear="right">

| Página | O que tem | Login |
| --- | --- | --- |
| `/` | O estado numa palavra e numa cor: rodando e livre, trabalhando, pausado, esperando a sua autorização, bloqueado, Docker parado. Logo abaixo, o que precisa de uma pessoa, cada coisa com o seu botão: autorizar, retomar, dar o segredo a um container gerenciado. Depois, se o PC pode ser desligado, tarefas agora, a última tarefa, a fila, as últimas tarefas com os logs e os recursos do computador. Recarrega a cada 10 segundos | nenhum |
| Tarefas e logs (`/local/logs`) | As últimas 100 tarefas: status, imagem, início no horário local, duração, código de saída, e o que cada uma imprimiu, para abrir ou baixar | nenhum |
| A tela de uma tarefa (`/local/screen/ID_DA_TAREFA`, numa porta própria) | Com `screen_view` ligado: o que uma tarefa rodando mostra na tela, ao vivo, quando a imagem serve noVNC na porta 6080. As listas de tarefas e os containers gerenciados têm os links enquanto ela responde: **Ver tela** para assistir, **Controlar** para usar o mouse e o teclado dela | nenhum |
| Segurança (`/local/safety`) | Se este computador está saudável, em alerta ou bloqueado, e por quê. Onde o dono lê os riscos e autoriza, ou retira uma autorização | nenhum: a decisão é do dono |
| Configuração (`/local/config`) | URL de poll, intervalo de poll, tarefas ao mesmo tempo, nome da máquina | nenhum |
| Configuração avançada (`/local/advanced`) | Imagens permitidas, qualquer imagem, limites de tempo, os limites de recursos, os dois tokens, o login de admin | `admin` / `admin` até ser trocado |
| Containers gerenciados (`/local/managed`) | [Containers gerenciados](#containers-gerenciados): a lista com estado e última execução; Iniciar, Parar, Ativar, Desativar | nenhum para os botões; o mesmo login para o editor, remover e o modo |
| Certificado (`/local/certificate`) | [Repasse de certificado](#repasse-de-certificado-opcional), opcional: importar um `.pfx` e a senha, validar, testar assinatura de PDF, desligar. A senha nunca é mostrada | o mesmo login, e uma confirmação |

- A página edita o mesmo `config.json` que o CLI, pela mesma validação. Uma mudança salva reinicia o serviço com o arquivo novo; os containers em execução não são tocados. Um valor inválido é recusado e nada é gravado.
- Troque a senha de admin com `shutup-and-run config set admin_password "NOVA" --apply`.
- Os limites de recursos (`resource_profile`, `max_job_cpus`, `max_job_memory`, `min_free_memory`, `min_free_disk`) ficam em Configuração avançada. Campo vazio usa o padrão do perfil, mostrado em cinza. `shutup-and-run config show` imprime os mesmos valores em "in force", e em `effective` com `--json`.
- As demais chaves são só pelo CLI. `shutup-and-run config keys` diz onde cada chave pode ser editada.
- Ela fica em inglês ou em português, um idioma por vez; um link troca e a escolha é lembrada.

**Ver a tela de uma tarefa.** Uma imagem que roda um navegador numa tela virtual pode servi-la com noVNC (por exemplo `ghcr.io/nailtongomes/rpa-worker-selenium` com `USE_XVFB=1`, `USE_VNC=1` e `USE_NOVNC=1`: noVNC na porta 6080, sem senha). Com `shutup-and-run config set screen_view true --apply` (ou Configuração avançada, com o login de administrador; num servidor ela já vem ligada), a página abre o noVNC conectado, para assistir ou controlar, enquanto a tarefa roda, num endereço próprio em `127.0.0.1` (uma porta que o sistema dá: a página do noVNC vem do container e nunca divide a origem da página). Do seu PC, o [monitor](MONITOR.pt-BR.md) assume o controle de uma tarefa de um servidor (`GET /v1/jobs/{id}/screen/...` com o token). O endereço é o do container da tarefa na bridge do Docker, dado pelo Docker; uma requisição não escolhe porta nem outro container, e nada muda para a tarefa: nenhuma porta, nenhum campo de rede. A pessoa no PC vê o que a tarefa mostrar. O noVNC em si não tem senha, então outro container na mesma bridge também chega nessa porta. No Windows, o `127.0.0.1:8787` da página é o encaminhamento de uma porta TCP pelo WSL2, que leva o WebSocket como qualquer outra conexão. O `doctor` diz `SCREEN_VIEW_NO_PAGE` quando a chave está ligada e a página não. `tests/screen/linux.sh` é o teste à mão.

A segurança da página, sem rodeios. Ela não pede token, então só responde a uma conexão de loopback que nomeia um host de loopback, e só aceita um formulário da própria origem. Nunca mostra token nem env de job; mostra o que os jobs imprimiram (os logs, abaixo). O login de admin afasta um curioso e **não** é uma barreira de segurança: quem usa o PC consegue ler o arquivo de configuração. Nada nela é acessível pela rede, e ela não foi feita para ficar atrás de um proxy. Numa máquina configurada com `config.toml` a página só mostra o status.

### Saída dos jobs

Cada job que rodou um container deixa na máquina o que imprimiu: os últimos 256 KiB de stdout e stderr, um arquivo por job em `logs/` ao lado do histórico (`/var/lib/shutup-and-run/logs/`, dentro da distribuição WSL no Windows), apagados depois de 7 dias. Vale para push, pull e gerenciado, e para qualquer jeito de terminar. Nada é mascarado. `shutup-and-run jobs logs ID` (ou `--last`, `--tail N`, `--json`) mostra um, `jobs --json` diz quais jobs têm log, e a página local lista os últimos em `/local/logs` para abrir ou baixar. Um job ainda rodando não tem arquivo: `jobs logs ID` e o link **até agora** da página leem do Docker o que ele imprimiu até o momento. O próprio Docker guarda no máximo 10 MB da saída de um container (dois arquivos de 5 MB), então um job ou um container gerenciado que imprime por dias não enche o disco. Quando o último job falha, o `doctor` mostra o comando do log dele.

Cada job também registra o que usou: o tempo de CPU, o máximo de memória que ocupou, os bytes que recebeu e enviou pela rede e o que gravou dentro do container (`cpu_ms`, `memory_peak_bytes`, `network_bytes` e `disk_bytes` no `jobs --json`, uma linha `used:` no `jobs`, uma coluna na página). O pull da imagem não entra em `network_bytes`. Enquanto a imagem baixa, o `jobs` diz `downloading the image: 120 MiB of 450 MiB` no lugar de `used:` (`pull` no `jobs --json`, a mesma coluna na página, `pulling` no `status.json`); o segundo número é o que o Docker já nomeou das camadas, então pode crescer. Os números vêm da leitura feita a cada 30 segundos enquanto ele roda, e já aparecem durante a execução (`so far`), então um job mais curto que isso pode não ter nenhum, e um pico curto pode escapar. O disco é lido uma vez, quando o container é removido. `shutup-and-run jobs --summary` resume os últimos 20: o maior pico de memória e a média, e quantos processadores ocuparam, e depois o mesmo por imagem, com a rede e o disco por job e o `memory` que uma requisição dessa imagem pode pedir (o dobro do maior pico, a partir de três tarefas medidas). Com cinco jobs medidos ou mais e espaço na máquina, ele sugere um `max_job_memory` (o dobro do maior pico, arredondado para cima em 256 MiB) e o `max_slots` que caberia nesse tamanho, e o `doctor` diz o mesmo como `ROOM_FOR_MORE_SLOTS`. Nenhum dos dois muda um limite.

**Quando falta memória.** A página e o `doctor` (`MEMORY_TO_FREE`) dizem quanto liberar, mais ou menos, antes de a próxima tarefa começar, e onde: no PC ou na VM do WSL2 onde as tarefas rodam. No Windows eles também mostram os programas que mais ocupam a memória do PC, somados por programa; processos do próprio Windows, o antivírus, o WSL e o worker ficam de fora, e nada é fechado pela pessoa. Essa lista só é lida enquanto a memória do PC está apertada e fica no PC: não vai para o `status.json`, um log, o `doctor --report`, um callback nem o corpo do poll. O worker também conta quanto tempo as tarefas novas esperaram por memória, hoje e em 7 dias, e guarda a menor memória livre de cada hora da semana; quando ela ficou curta dentro do horário em que ele é emprestado, o `doctor` sugere um `lend_hours` que evita essas horas (`MEMORY_SHORT_HOURS`), depois de três dias de horas com leitura. Quando a última tarefa num PC Windows termina, a VM do WSL2 descarta o cache que ela encheu, e o Windows recebe essa memória de volta na hora; `wsl limits --apply` também põe `autoMemoryReclaim=dropcache` no `.wslconfig` (`WSL_MEMORY_NOT_RECLAIMED` enquanto falta). Veja [docs/FAQ.pt-BR.md](FAQ.pt-BR.md#o-que-fecho-quando-falta-memória).

## Containers gerenciados

Para trabalho recorrente que não precisa de orquestrador, como um RPA em Selenium que roda a cada quinze minutos, o worker pode iniciar containers sozinho, a partir de definições guardadas na máquina. Não é um segundo Compose ou Kubernetes: a definição é o mesmo pedido de um job (imagem, comando, env, CPU, memória, shm, tempo limite), mais quando rodar.

| Política | Quando roda |
| --- | --- |
| `once` | Só quando alguém aperta Iniciar (ou `managed start NOME`) |
| `interval` | De novo a cada `interval_secs` (60 ou mais), contado de início a início. Nunca dois ao mesmo tempo: se a execução ainda não acabou quando chega a hora, a próxima vem depois dela. Depois de o serviço ficar parado, uma execução, não uma por intervalo perdido. Uma execução que falhou não é repetida antes da hora |
| `always` | Iniciado de novo sempre que termina. A espera é de 30 s e dobra até 15 min enquanto as execuções durarem menos de um minuto; uma execução que durou um minuto zera a contagem. Sem `timeout_secs` recebe `max_timeout_secs`, e é iniciado de novo depois disso |

**Um modo de trabalho por vez.** Containers gerenciados só rodam no **modo gerenciado**. Nesse modo o worker não faz poll, e `POST /v1/jobs` responde `409` `{"error":"managed mode","code":"MANAGED_MODE"}`. Fora dele, nenhum container gerenciado inicia. O modo só muda quando nada está rodando ou iniciando; senão a troca é recusada (`MANAGED_BUSY`) e nada é interrompido. O modo sobrevive a reinícios.

```bash
sudo shutup-and-run managed apply examples/managed/rpa-selenium.json
printf '%s' "$API_TOKEN" | sudo shutup-and-run managed secret rpa-selenium API_TOKEN
printf '%s' "$CERTIFICATE_ID" | sudo shutup-and-run managed secret rpa-selenium CERTIFICATE_ID
sudo shutup-and-run managed mode on
sudo shutup-and-run managed list
```

Ou na página local: **Containers gerenciados** lista cada um com estado, política, última execução e os botões Iniciar, Parar, Ativar e Desativar; o editor e a troca de modo pedem o login de administrador.

- **Cada execução é um job comum.** Precisa de imagem na allowlist, ocupa um dos `max_slots`, recebe os limites de CPU e memória da máquina, obedece à pausa, às checagens de memória e disco livres, ao `min_idle_secs` e às checagens de segurança do dono, tem tempo limite e aparece em `shutup-and-run jobs`. Quando a máquina recusa, o início **espera** e é tentado de novo 30 segundos depois; isso nunca conta como falha do container.
- **Segredos.** Os valores de `secret_env` ficam no arquivo de histórico do worker (modo 600) e só chegam ao env do container. Nenhum comando, página, log ou arquivo de status os imprime. Em um arquivo, `"API_TOKEN": null` significa "o valor que esta máquina já tem", então a definição pode ficar em um repositório. Um container com segredo sem valor não inicia.
- **Parar e desativar.** Parar encerra o container agora, e ele fica parado até alguém iniciar. Desativar não inicia mais nada e deixa a execução em andamento terminar.
- **Reinícios.** O container em execução é reencontrado pela linha do job, então um worker reiniciado não inicia um segundo. Um container que terminou com o worker ou o Docker parados fica registrado como `interrupted`, e a política decide o que vem depois.
- A definição não monta pastas, não publica portas e não roda privilegiada, como um job. Uma edição vale para a próxima execução.

## Repasse de certificado (opcional)

Desligado por padrão. Algumas tarefas assinam documentos com o certificado digital do dono, um arquivo PKCS#12 (`.pfx`, `.p12`) e a senha dele. O dono da máquina pode importar um, e a partir daí **todo container que esta máquina iniciar** consegue ler os dois. Não há lista por imagem, por decisão: ou o dono confia em toda tarefa, ou deixa desligado.

> Quando ativado, todo container executado por este worker pode acessar o certificado configurado e a senha dele. A montagem somente leitura protege o arquivo original contra alteração, mas não impede copiar, exportar ou usar a chave privada. Ative este recurso apenas se você confia em toda carga de trabalho que pode rodar nesta máquina.

```
SHUTUP_AND_RUN_CERT_PASSWORD='...' shutup-and-run certificate set --file "C:\Users\Ana\cert.pfx" --accept-risk --apply
shutup-and-run certificate status          # ligado ou não, e qual arquivo foi importado
shutup-and-run certificate validate        # abre com a senha, tem chave, não expirou
shutup-and-run demo sign --configured      # assina um PDF fictício com ele, num container
shutup-and-run certificate disable --forget --apply
```

O mesmo está na página local, em Configuração avançada, **Certificado**: escolha o arquivo, digite a senha, marque a confirmação. A senha nunca é mostrada de novo, e nunca é um argumento de linha de comando: vem de `SHUTUP_AND_RUN_CERT_PASSWORD` ou, com `--password-stdin`, da entrada padrão.

O que o container recebe, qualquer que fosse o nome do arquivo original:

| | |
| --- | --- |
| `/run/shutup-and-run/certificate/client.pfx` | O certificado, somente leitura. Também em `SHUTUP_AND_RUN_CERT_PATH`. |
| `/run/shutup-and-run/secrets/certificate-password` | A senha, como único conteúdo do arquivo, somente leitura. Também em `SHUTUP_AND_RUN_CERT_PASSWORD_FILE`. |

As duas variáveis contêm caminhos, nunca a senha. Uma tarefa não muda nenhum dos caminhos, não tem campo que monte nada, e os valores que ela mesma der a essas duas variáveis são descartados.

Como fica guardado. `certificate set` confere o arquivo primeiro (precisa abrir com a senha, ter chave privada e não estar expirado) e depois o copia para junto da configuração, em `/etc/shutup-and-run/certificate/`, modo 600, com a senha num arquivo próprio. Nenhum dos dois está no `config.json`, em log, no histórico de tarefas, em callback, em relatório, nem em nada enviado à URL de poll. O arquivo original é só lido. Cada tarefa recebe suas próprias cópias em `/run/shutup-and-run/jobs/<id>/`, que é memória e não disco, e elas são apagadas quando a tarefa termina, também depois de timeout, falha ao iniciar ou reinício. A troca de certificado vale para a próxima tarefa; a que está rodando fica com o que tinha.

O que isto não é. Não é isolamento nem cofre. A senha importada é um arquivo comum que o root da máquina lê; no Windows essa máquina é a distribuição WSL2, e o usuário dela é root ali. Apagar um arquivo não o elimina do disco. `certificate validate` diz que o arquivo é utilizável, não que o sistema de um tribunal ou de um banco o aceita. `demo sign` faz uma assinatura básica de PDF (`adbe.pkcs7.detached`) e a verifica com openssl; não é PAdES e não diz nada sobre ICP-Brasil.
