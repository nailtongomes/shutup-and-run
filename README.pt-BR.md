# shutup-and-run

[English](README.md)

[![CI](https://img.shields.io/github/actions/workflow/status/nailtongomes/shutup-and-run/ci.yml?branch=main&label=CI)](https://github.com/nailtongomes/shutup-and-run/actions/workflows/ci.yml)
[![Última release](https://img.shields.io/github/v/release/nailtongomes/shutup-and-run)](https://github.com/nailtongomes/shutup-and-run/releases/latest)

**Rode os robôs das suas automações nas máquinas que você já tem, ou nos PCs dos seus clientes, e acompanhe tudo numa página.**

É um programa só, pequeno, que fica em cada máquina. Você (ou o seu n8n, Kestra ou API) entrega uma tarefa; ele inicia o contêiner, mantém dentro dos limites, para no tempo limite e avisa como terminou. O monitor junta todas as máquinas numa página, no seu PC ou num painel web seu.

![O monitor: os números da frota, o trabalho de cada servidor no seu cartão, o selecionado com as tarefas rodando agora e as repetições](docs/screenshots/pt-monitor.png)

**Atalhos:** [Comandos do dia a dia](docs/COMMANDS.pt-BR.md) · [Runbooks](docs/runbooks/README.md) · [Toda a documentação](docs/README.pt-BR.md) · [FAQ](docs/FAQ.pt-BR.md) · [Em uma página, com imagens](https://nailtongomes.github.io/shutup-and-run/pt/)

## O que você quer fazer?

| Quero | Vá para |
| --- | --- |
| Rodar robôs num servidor Linux meu | [Servidor Linux novo](docs/runbooks/servidor-linux.md) |
| Rodar scripts numa VM Windows, os que já estão nela também, e abrir a tela dela no navegador | [VM Windows](docs/runbooks/vm-windows.md) |
| Perguntar a uma IA, no celular, se o robô de um cliente rodou, e receber o log | [Agente de operações](docs/runbooks/agente-de-operacoes.md) |
| Rodar um script curto de Python em qualquer servidor com vaga, do meu sistema ou de um notebook | [Rodar scripts na frota](docs/runbooks/rodar-scripts.md) |
| Pôr no ar um serviço pequeno ou um protótipo, em um caminho do meu domínio | [Publicar um micro app](docs/runbooks/micro-apps.md) |
| Repetir ou agendar um robô, ou corrigir um que já repete | [Publicar e repetir um robô](docs/runbooks/robo.md) |
| Saber por que um robô falhou | [Um robô falhou](docs/runbooks/robo-falhou.md) |
| Abrir tudo de qualquer lugar e dar um link ao cliente | [Painel web e link do cliente](docs/runbooks/painel-web.md) |
| Acessar um site com o IP da casa do cliente | [Internet de um cliente](docs/runbooks/internet-do-cliente.md) |
| Rodar tarefas no PC que o cliente usa, sem atrapalhar | [PC de um cliente](docs/runbooks/pc-do-cliente.md) |
| Atualizar as máquinas | [Atualizar tudo](docs/runbooks/atualizar.md) |
| Integrar com n8n, Kestra ou a minha API | [A API em resumo](docs/API.pt-BR.md) e [exemplos](examples/README.md) |

## Como funciona

```text
   você, n8n, Kestra ou sua API                  o monitor (seu PC ou painel web)
          |                                               |
          |  POST /v1/jobs, com o token                   |  lê, envia, cancela, abre a tela
          v                                               v
   +----------------------+    +----------------------+    +--------------------------+
   | Servidor Linux       |    | VM Windows sua       |    | PC Windows de um cliente |
   | tarefas = contêineres|    | tarefas = scripts    |    | tarefas = contêineres    |
   +----------------------+    +----------------------+    | ele busca o trabalho     |
          \                        /                       | numa URL sua             |
           \__ sem porta aberta: __/                       +--------------------------+
               pelo seu relay
```

- **Uma tarefa** é uma imagem (ou um script, no Windows), com variáveis, tempo limite e limites de processador e memória. Só roda o que está na lista permitida da máquina.
- **Cada máquina tem vagas.** Cheia, ela recusa na hora: não há fila nela. Quem decide para onde mandar é o seu orquestrador, ou você.
- **Uma tarefa pode voltar sozinha** num servidor: depois de cada execução ou em horários marcados.
- **Nada precisa de porta aberta.** Um servidor pode ser alcançado pelo seu [relay](docs/SERVIDOR.pt-BR.md); o PC do cliente só faz conexões de saída.
- **No PC do cliente, a pessoa vem primeiro:** um job por vez, limites de memória e processador, e o botão de pausa é dela.

## Início rápido

### Servidor Linux

Com um relay no monitor, clique em **+ Novo servidor** e cole a linha que ele dá. Sem relay, num Ubuntu com IP público (troque a imagem e o IP de quem envia as tarefas):

```bash
curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh \
  | sudo SHUTUP_AND_RUN_PROFILE=server \
         SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/voce/robo \
         SHUTUP_AND_RUN_ALLOW_FROM=203.0.113.20 bash
```

```bash
sudo shutup-and-run doctor
```

### O monitor no seu PC Windows

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
shutup-and-run monitor on
```

Abra `http://127.0.0.1:8789` e adicione o servidor.

### VM Windows sua

A linha vem do monitor: **+ Novo servidor**, marque **É uma máquina Windows** e, para abrir a tela pelo painel web, a área de trabalho. [Passo a passo](docs/runbooks/vm-windows.md).

### PC Windows de um cliente

Precisa do WSL2 e de uma URL sua que entregue o trabalho:

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
shutup-and-run wsl install --poll-url "https://orquestrador.example/poll?user=ana"
```

[Passo a passo](docs/runbooks/pc-do-cliente.md).

## Comandos do dia a dia

No Linux, com `sudo`. `shur` é o nome curto do mesmo programa.

| Para | Comando |
| --- | --- |
| Ver o estado | `shutup-and-run status` |
| Descobrir o problema, com o próximo passo | `shutup-and-run doctor` |
| Ver as últimas tarefas | `shutup-and-run jobs` |
| Ler o que a última tarefa imprimiu | `shutup-and-run jobs logs --last` |
| Pausar e voltar | `shutup-and-run pause --for 2h` · `shutup-and-run resume` |
| Mudar uma configuração | `shutup-and-run config set max_slots 8 --apply` |
| Atualizar um Linux | `shutup-and-run upgrade` |
| Atualizar um Windows | `irm …/install.ps1 \| iex`, a linha de instalação |

A lista completa, por máquina e com curl: [Comandos do dia a dia](docs/COMMANDS.pt-BR.md).

## Segurança, o essencial

- **O token de um servidor vale como senha de root dele.** Guarde num cofre, nunca em código.
- **Três tokens errados banem o endereço por 48 horas.** `sudo shutup-and-run bans lift IP` libera.
- **Uma tarefa não é isolada como num sandbox.** Ela não monta pastas da máquina, não publica portas e não roda privilegiada, mas tem rede e os privilégios comuns do Docker. Rode só imagens suas.
- **O PC de um cliente não é seu.** Quem o usa consegue ler o token de poll e as variáveis de cada tarefa. Mande só segredos de vida curta.
- **O dono da máquina decide.** Empréstimo, internet e certificado só são ligados nela.

Mais: [SECURITY.md](SECURITY.md) e [o que o operador aceita](docs/CONVENTIONS.md).

## O que ele não faz

Não tem fila, não encadeia tarefas, não tenta de novo uma que falhou e não escolhe a máquina: isso é do seu orquestrador. Não devolve arquivos nem dados da tarefa: ela mesma os envia; o que ela imprimiu fica 7 dias na máquina. Não roda no macOS. A lista toda está em [Limites](docs/CONFIGURATION.pt-BR.md#limites).

Se você precisa de um plano de controle que distribui trabalho num cluster, veja **Nomad** ou **HTCondor**. Para um motor de workflows com fila, **Tork**. Para jobs de CI, os runners do **GitLab** e do **GitHub Actions**.

## Mais

- [Toda a documentação](docs/README.pt-BR.md), por assunto.
- Um agente de IA que instala ou conserta uma máquina começa pelo [FOR-AGENTS.md](docs/FOR-AGENTS.md). Todo comando aceita `--json`, não faz perguntas e tem código de saída fixo.
- Para mudar o código: [CONTRIBUTING.md](CONTRIBUTING.md). Da 1.0.0 em diante, nenhuma `1.x` quebra as suas integrações ou configurações ([versões](docs/RELEASES.md)).

Licença MIT.
