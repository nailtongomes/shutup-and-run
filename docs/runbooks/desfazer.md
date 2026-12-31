# Fiz besteira, e agora?

[Runbooks](README.md)

**Quando:** você removeu, parou ou trocou algo sem querer.

**Antes de tudo:** pare e respire. Não tente consertar com outra mudança. Em **Links de clientes e acessos**, no fim da página, **Acessos** mostra o que foi feito, em quê e a que horas.

## O caminho de volta de cada coisa

| O que aconteceu | Tem volta? | Faça |
| --- | --- | --- |
| Removi um servidor, um relay, um valor ou um modelo | Sim, por 30 dias | [Recuperar](#recuperar) |
| Troquei um valor ou um token por um errado | Sim, por 30 dias | [Recuperar](#recuperar) |
| Restaurei o snapshot errado | Sim, por 30 dias | [Recuperar](#recuperar), na cópia de logo antes. Os caminhos e logins dos micro apps não voltam por aí: restaure um snapshot que os tenha |
| Apaguei arquivos de um robô | Sim, por 7 dias (`1.8.0`) | **Arquivos dos robôs**, **Excluídos**, **Restaurar** |
| O link de um arquivo acabou antes de o cliente baixar | Sim: por um dia, se você enviou o arquivo; por 7, se é de um robô (`1.9.0`) | **Arquivos compartilhados**, **Prorrogar** |
| Cancelei o link de um arquivo | Não | Envie o arquivo de novo e mande o link novo |
| Removi um micro app | Sim, por 7 dias (`1.7.0`) | **Micro apps**, **Removidos**, **Restaurar** |
| Subi uma versão ruim de um micro app | Sim, menos os dados (`1.8.0`) | **Micro apps**, **Voltar à versão anterior** |
| Parei uma repetição que enviei por este monitor | Sim, por 30 dias | [Criar de novo](#parei-uma-repetição) |
| Parei uma repetição que o n8n ou outra pessoa enviou | Só por quem enviou | [Pedir de novo](#parei-uma-repetição) |
| Pausei um servidor | Sim | **Retomar servidor**; com hora marcada, ele volta sozinho. O que o n8n enviou durante a pausa foi recusado: envie de novo |
| Cancelei uma tarefa | Não | [Confira antes de rodar de novo](#cancelei-uma-tarefa) |
| Reiniciei uma máquina | Não | O que rodava foi interrompido. As repetições voltam sozinhas; as outras, trate como canceladas |
| Baixei um script por cima de outro | Sim, uma versão | **Scripts**, **Desfazer** |
| Revoguei um link de cliente | Não | Crie outro e envie ao cliente |
| Revoguei a chave de uma IA | Não | Crie outra e troque na IA |
| Perdi a credencial do painel | Não | [Faça outra](copia-e-segredos.md#a-credencial-do-painel-web), na máquina dele |
| Pus uma senha no GitHub | Não | Troque a senha **agora**. Apagar o arquivo não adianta |
| O painel ou o monitor não abre | Quase sempre | [O monitor não abre](#o-monitor-não-abre) |

## Recuperar

1. Em **Mais**, clique em **Recuperar**. Cada linha é uma cópia: a hora e o que ela traz de volta (`+` o que falta, `~` o que mudou).
2. Escolha a cópia **de logo antes** do engano e clique em **Ver e recuperar**. Nada mudou ainda.
3. Deixe **Mesclar** marcado: ele traz de volta e não remove nada. Se um nome com `~` foi mudado de propósito depois da cópia, essa mudança também volta atrás: anote para refazer.
4. **Restaurar**.

**Confira:** o servidor volta a responder. Recuperar também guarda uma cópia antes, então dá para voltar da volta.

O que as cópias **não** têm: as repetições, os links de cliente, as chaves de IA e o histórico das tarefas.

## Parei uma repetição

1. Abra o servidor. No fim de **Repetições**, abra **Repetições paradas**.
2. Clique em **Criar de novo**: o pedido vai para o formulário de envio, sem começar.
3. Confira o horário e o ambiente e clique em **Revisar e executar**.

Se o formulário disser que ela não foi enviada por este monitor, ele só sabe a imagem, o nome e o horário. O comando e as variáveis estão com quem a enviou: envie de lá, no n8n por exemplo.

Se eram várias cópias do mesmo envio, o formulário avisa. As que ainda repetem não são duplicadas, a menos que o `job_key` tenha `{run}`.

## Cancelei uma tarefa

Não rode de novo antes de saber até onde ela foi. Veja o **Log** e, se ela entrega algo a um portal, olhe no portal. Rodar de novo pode entregar o mesmo documento duas vezes. Depois, **Reaproveitar** traz o pedido de volta para o formulário.

## O monitor não abre

Desde a 0.4.8, se a lista (`monitor.json`) estraga, ele abre sozinho com a cópia mais nova e avisa no topo de quando ela é. Confira o que mudou depois dessa hora. A lista estragada fica guardada como `monitor.json.bad`. Se o arquivo dos links de clientes estragar, os links param: crie outros.

Se mesmo assim não abre e o erro é `MONITOR_FILE_INVALID`, a lista está inteira, mas foi editada à mão ou é de uma versão mais nova. Primeiro, atualize. Se não resolver, as cópias ficam ao lado dela, na pasta `copies`:

1. Pare o monitor.
2. **Renomeie** o `monitor.json`, não apague. No PC ele fica em `%LOCALAPPDATA%\shutup-and-run` (Windows) ou `~/.config/shutup-and-run`.
3. Inicie o monitor. Ele abre vazio.
4. [Recuperar](#recuperar), na cópia mais nova.

No painel em Docker, na pasta do `compose.yml`, os passos 1 a 3 são:

```bash
docker compose stop monitor
docker run --rm --volumes-from "$(docker compose ps -aq monitor)" alpine mv /data/monitor.json /data/monitor.json.estragado
docker compose start monitor
```

## Não achei meu caso

Não apague nada. Anote a hora, o que você fez e o que a tela disse, salve um snapshot e fale com quem está no [caderno](caderno.md).
