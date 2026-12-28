# Um robô falhou ou travou

[Runbooks](README.md)

**Quando:** uma tarefa terminou mal, demora demais ou não começa.

## 1. Leia o que aconteceu

1. No monitor, sem servidor escolhido, veja as falhas da última hora. Ou, no servidor, abra as tarefas encerradas e filtre as falhas.
2. Abra o **Log** e clique em **Primeiro erro**.
3. Quer ajuda de uma IA? **Copiar para IA** leva o fim do log e como a tarefa terminou. Leia antes: um log pode conter uma senha.

Na máquina, o mesmo:

```bash
sudo shutup-and-run jobs --limit 20
sudo shutup-and-run jobs logs ID --tail 100
```

## 2. O que o motivo quer dizer

| Motivo | O que houve | Faça |
| --- | --- | --- |
| `exited`, com código diferente de 0 | O próprio robô falhou | Leia o log. O problema está no robô, no site ou numa variável. |
| `timeout_kill` | Passou do tempo limite | Aumente o tempo, ou veja a tela para saber onde parou. |
| `start_failed` | O contêiner não chegou a iniciar | Prepare a imagem; confira o nome, a tag e o `docker login`. |
| `interrupted` | A máquina, o Docker ou o serviço parou no meio | A tarefa não volta sozinha. Envie de novo com outra `job_key`. |
| `launcher_kill` | Alguém cancelou | Nada a fazer. |
| Falta de memória (`oom_killed`) | Usou mais memória do que o limite | Em **Administração do servidor**, **Capacidade**, aplique a sugestão (0.4.9), ou aumente `memory` no pedido, até o limite por tarefa do servidor. |

## 3. Está travado agora

1. Na tarefa, clique em **Assumir controle**: a tela abre com o seu mouse e teclado. Resolva o captcha, o segundo fator ou a janela.
2. De longe, peça à sua IA "me manda um print do robô" ([como ligar](painel-web.md#ligar-uma-ia)): o link mostra se há uma janela aberta.
3. Num servidor Windows, use **Ver tela** ou **Controlar tela**, na página do servidor.
4. Não resolveu? **Cancelar**. Uma repetição volta sozinha depois do intervalo.

A tela de uma tarefa só existe se a imagem serve noVNC. Na `rpa-worker-selenium`, ponha no `env`: `USE_XVFB=1`, `USE_VNC=1`, `USE_NOVNC=1`.

## 4. Não começa

- **Repetição esperando vaga:** o servidor está cheio. Ela pega a próxima vaga que abrir.
- **Servidor pausado:** clique em **Retomar servidor**.
- **Falhas repetidas:** corrija a causa e use **Editar** na repetição, aba **Imagem, comando e variáveis**, depois **Iniciar agora**.
- **Horário errado:** o relógio do servidor pode estar em UTC. Veja [servidor Linux novo](servidor-linux.md), passo 6.

Se o servidor inteiro está ruim: [servidor com problema](servidor-com-problema.md).
