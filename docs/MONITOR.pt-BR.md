# O monitor: seus servidores e relays numa página

[English](MONITOR.md) · [Toda a documentação](README.pt-BR.md)

`shutup-and-run monitor` é uma página no seu próprio PC (`http://127.0.0.1:8789`) que lê seus servidores com os tokens deles e seus relays com o do operador. Nada é aberto num servidor por causa dela. A mesma página num servidor seu, atrás do seu proxy reverso, é o [painel web](MONITOR-WEB.md).

```
shutup-and-run monitor        # em primeiro plano; Ctrl+C para
shutup-and-run monitor on     # Windows: agora e a cada logon, com um atalho
shutup-and-run monitor off
```

![O monitor: os números da frota, o trabalho de cada servidor no seu cartão, o selecionado com as tarefas rodando agora e as repetições; as encerradas recolhidas numa linha](screenshots/pt-monitor.png)

## O que se faz nele

| Para | Use |
| --- | --- |
| Ver todos os servidores de uma vez | Os cartões ficam no lugar: Linux primeiro, depois Windows, por nome (0.4.14). Nenhum servidor escolhido: o que roda em todos e o que falhou na última hora. Um número no topo filtra os servidores. |
| Enviar uma tarefa, ou muitas | **Empurrar tarefa** no cartão do servidor. Um modelo guarda o pedido para a próxima vez; **Reaproveitar** traz de volta o de uma tarefa já enviada. |
| Fazer uma tarefa voltar sozinha | **+ Repetir** (depois de cada execução) ou **+ Agendar (cron)** (em horários marcados), no formulário de envio. |
| Mudar uma repetição | **Editar** (0.4.8, um botão só): horário e cliente, ou imagem, comando, limites e ambiente, na próxima execução ou agora, sem pará-la. **Pausar**, ao lado, segura por uma hora, quatro, até amanhã ou até você retomar. |
| Ver, baixar, enviar ou apagar os arquivos que os robôs guardam | **Arquivos dos robôs**, no cartão do servidor (1.1.0). No painel web, também um link de um arquivo (1.2.0) ou de uma pasta (1.9.0) para o cliente. [Passo a passo](runbooks/arquivos-dos-robos.md). |
| Mandar um arquivo seu por link, ou receber um | **Arquivos compartilhados**, no topo do painel web (1.9.0): dias, downloads e senha, já preenchidos ou opcionais. [Passo a passo](runbooks/compartilhar-arquivos.md). |
| Mover uma repetição para outro servidor | **Mover**, na linha dela (0.4.14): testar lá e decidir depois qual fica, ou mover de vez. [Passo a passo](runbooks/mover-repeticao.md). |
| Pausar um servidor | **Pausar servidor**, por 1 hora, 4 horas, até amanhã ou até alguém retomar (0.4.8). Com hora marcada, ele volta sozinho. |
| Caber mais tarefas em um servidor, ou dar mais memória a elas | **Administração do servidor**, **Capacidade** (0.4.9): quanto cada tarefa usou em 7 dias, quantas cabem ao mesmo tempo, e uma sugestão para aplicar, mudar à mão (`1,7`, `1,7g`, `512m`: a tela diz o que entendeu, 0.4.13) ou desfazer. Sem reiniciar. |
| Achar como fazer algo | **Como fazer** (0.4.10), no topo: o que mais se faz, com trechos para copiar e a página de cada um. |
| Perguntar a uma IA se um robô rodou e receber o log por um link | **Agente de operações**, onde se cria a chave de um agente no painel web (0.4.11). [Passo a passo](runbooks/agente-de-operacoes.md). |
| Escolher quem recebe scripts curtos, e ver isso num olhar | **Etiquetas**, em **Editar servidor** no painel web (0.4.10). Elas aparecem como chips no cartão do servidor, `scripts` e `sandbox` cada uma com a sua cor (0.4.12). [Passo a passo](runbooks/rodar-scripts.md). |
| Ler o que uma tarefa imprimiu | **Log**, ao vivo enquanto ela roda, com **Copiar para IA**. |
| Passar um captcha, um segundo fator ou uma janela | **Assumir controle** da tela da tarefa. A imagem serve noVNC: `rpa-worker-selenium` com `USE_XVFB=1`, `USE_VNC=1`, `USE_NOVNC=1` no env. |
| Pôr uma máquina sem porta aberta | **+ Novo servidor** no cartão de um relay dá a linha de instalação, Linux ou Windows. |
| Atualizar um servidor | **Atualizar** no cartão, sem tarefa rodando. Um servidor Windows anterior à 0.3.14 recebe a linha para rodar uma vez na máquina. |
| Deixar segredos fora dos pedidos | **Valores**: o pedido diz `{{kv.NOME}}`. |
| Desfazer um engano | **Recuperar**, em **Mais**: uma cópia da lista antes de cada remoção ou troca, e uma por dia, por 30 dias. Uma repetição parada daqui fica em **Repetições paradas**. [Passo a passo](runbooks/desfazer.md). |
| Mudar de PC | **Salvar snapshot**, com senha, e **Restaurar snapshot** no outro. |
| Dar ao cliente um monitor dele | **Compartilhar com o cliente**: um arquivo com aquele servidor, o token e os modelos dele, selado com senha. |

Dê um nome a cada robô com `COMPUTERNAME` no env: é assim que o monitor e o link do cliente o mostram.

O que cada parte lê e escreve, e a segurança: [SERVER.md](SERVER.md#watching-from-your-pc-shutup-and-run-monitor). Os códigos e o próximo passo de cada um: [FOR-AGENTS.md](FOR-AGENTS.md#codes-and-hints).

## Scripts de um servidor Windows

No servidor Windows que tem uma pasta de scripts definida ([passo a passo](runbooks/vm-windows.md#rodar-um-script-que-já-está-na-vm)), o botão **Scripts** do cartão mostra a lista, com data e tamanho (0.3.16). A pasta é a que você escolher: **Usar outra pasta** gera a linha para rodar naquela máquina, e este navegador lembra o caminho para a próxima.

- **Executar…** pede os argumentos, o tempo máximo e os servidores. Marque vários para rodar o mesmo script em cada um; cada servidor mostra o próprio resultado e o log. Um script que já está rodando num servidor não começa de novo nele, a menos que você marque **Permitir outra execução ao mesmo tempo** (0.4.1).
- Cada script e cada comando salvo mostra quando rodou pela última vez e como terminou (0.4.1). Clique para ver o log.
- **Salvar comando** guarda o script, os argumentos, os servidores e uma nota com um nome, neste monitor. Da próxima vez ele aparece em **Comandos salvos**.
- **Mais opções** leva o pedido para **Empurrar tarefa**, para repetir em horários, usar variáveis ou limites.
- **Baixar um script para a pasta** recebe qualquer endereço que o servidor alcance (no GitHub, o do botão **Raw**) e grava o script na pasta de cada servidor marcado. Se algum servidor já tem um com esse nome, a pergunta diz quais (0.4.2): a versão atual fica ao lado da nova como `.bak`, até você apagar. **Substituir…**, na lista, preenche o nome. **Desfazer** volta para a versão anterior.
- **Arquivos gerados pelos scripts** lista os arquivos mais novos de uma pasta que a máquina libera e baixa um de cada vez (0.4.1). Fica desligado até você informar a pasta na própria máquina ([SERVER.md](SERVER.md#the-files-its-scripts-leave-041)).

O script começa na hora, com o usuário logado na máquina. Cancelar, histórico e log são os de qualquer tarefa. Links de cliente e agentes de IA não têm acesso.

**Reiniciar a máquina** (0.4.1), no cartão de um servidor Windows que ligou essa opção, reinicia a VM quando ela esvazia e a retoma quando ela volta ([SERVER.md](SERVER.md#restarting-the-machine-from-the-monitor-041)).

## Relays de internet

A página também lista os PCs que emprestam a conexão: de onde cada um conecta, quantos contêineres o usam, qual está em espera e qual está fora, com a instalação de um PC novo em uma linha ([SERVIDOR.pt-BR.md](SERVIDOR.pt-BR.md)).

![Relays de internet no monitor: quatro PCs, três conectados com endereço, conexões, contêineres e bytes, um fora há 26 horas](screenshots/pt-monitor-relays.png)

## O painel web

O monitor num servidor seu, para abrir de qualquer lugar ([montagem](runbooks/painel-web.md), [todos os detalhes](MONITOR-WEB.md)). Você entra com uma credencial de administrador, e cada acesso fica registrado por 30 dias. Ele acrescenta:

- **Um link para o cliente**: as tarefas dele em execução, em todos os servidores, pelo começo do `job_key`, ou tudo de um servidor, com o que você marcar: próximas execuções, antecipar uma repetição, o log, ver ou controlar a tela, cancelar. Sem instalar nada e sem token na mão dele.
- **A área de trabalho de um servidor Windows**: ver ou controlar, só para o administrador.
- **Agentes de IA**: um servidor MCP em `/mcp`, para o Claude, o Claude Code ou o n8n responder "o que falhou hoje e por quê?" e, com as permissões que você der à chave, antecipar uma repetição, rodar um pedido de novo, entregar o link da tela de uma tarefa ou de um arquivo que os scripts de um servidor Windows geraram, pausar um servidor ou cancelar uma tarefa. O agente de um cliente recebe uma chave que alcança só as tarefas dele.
- **Sinais de vida**: scripts em máquinas que você não controla avisam que rodaram com uma linha.
- **Um link para acompanhar uma execução**: `{watch}` no env de um envio vira um link só daquela tarefa.
- **Um link de análise**: um novo por dia, com contagens e pseudônimos, para uma ferramenta ou uma IA.

Nos dois, **Observação** avisa cedo o que um servidor que ainda responde pode esconder (processador que nenhuma tarefa explica, disco acabando, imagem nunca vista, script Windows que parou de escrever, VM que não voltaria de um reinício), e **Segredos** mostra e copia, a pedido, cada Valor e o token de cada servidor.

As imagens vêm de uma cena inventada, `scripts/monitor-screenshots.sh`.
