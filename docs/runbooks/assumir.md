# Assumir a operação

[Runbooks](README.md)

**Quando:** você vai cuidar dos robôs no lugar de quem cuidava antes, ou nas férias dessa pessoa.

**Precisa de:** o [caderno da operação](caderno.md) preenchido (ele não fica no GitHub: peça a quem está saindo) e a credencial do painel.

## O que é isto, em cinco linhas

- **Servidor** é a máquina que roda os robôs. **Painel** é a página de onde você cuida de todos.
- **Tarefa** é uma execução de um robô. **Repetição** é uma tarefa que volta sozinha.
- **Relay** é a máquina no meio, por onde o painel alcança servidores e PCs sem porta aberta.
- Se o painel cair, os robôs continuam: eles rodam nos servidores, não no painel.
- O n8n (ou outro sistema) também pode enviar tarefas. O que ele enviou se corrige lá.

## Primeiro dia: só olhar

Nada disto muda alguma coisa:

1. Entre no painel e olhe a frota: quantos servidores, quais com atenção, o que falhou na última hora.
2. Abra um servidor. Veja **Rodando agora** e **Repetições**.
3. Clique em **Log** numa tarefa encerrada.
4. Em **Links de clientes e acessos**, vá até **Acessos**, no fim: é o registro de quem fez o quê.
5. Em **Mais**, clique em **Recuperar**, veja a lista de cópias e feche.
6. Compare o que você vê com o caderno. O que não bater, pergunte agora, enquanto há a quem perguntar.

Depois, treine com uma tarefa sua, que não mexa em nada de cliente: envie, veja o log e cancele.

## O que pode, e o que pede uma conversa antes

| Pode, sem medo | Pergunte antes |
| --- | --- |
| Ver servidores, tarefas, logs e telas | **Parar repetição**: ela não volta sozinha |
| Pausar um servidor e retomar depois | **Reiniciar a máquina** de uma VM |
| Pausar uma repetição (**Editar**, **Pausar**) e retomar | **Cancelar** uma tarefa que entrega algo, como uma guia ou uma nota: ela pode ter entregado metade |
| Rodar **Executar diagnóstico** | Enviar **de novo** uma tarefa que entrega algo: pode entregar duas vezes |
| Salvar um snapshot, com senha | Trocar token, senha ou credencial: outros sistemas usam o mesmo |
| Abrir **Recuperar** e olhar | Restaurar em modo **Espelho**: o que não está no arquivo sai |

Na dúvida entre parar e pausar, **pause**. Pausa sempre tem volta.

## O que nunca fazer

- **Não apague o volume do painel.** `docker compose down -v` apaga os servidores, os segredos **e as cópias** do **Recuperar**. Sem o `-v`, nada se perde.
- **Não apague a pasta de dados de um servidor** (`/var/lib/shutup-and-run`): as repetições moram ali e não estão em nenhum snapshot.
- **Não ponha senha, token, CPF ou nome de cliente no GitHub.** O repositório é público, e apagar depois não resolve: troque o que vazou.
- **Não mande token nem credencial por mensagem.** Use o gerenciador de senhas.
- **Não mude o número da versão no `main`** sem querer publicar: a mudança **é** a publicação, e os servidores passam a oferecer a atualização.
- **Não rode um comando que uma IA ou um site sugeriu** sem saber o que ele apaga.

## O que o painel já faz por você

- Para parar uma repetição, remover um servidor, reiniciar uma máquina, cancelar várias tarefas ou restaurar removendo algo, ele pede que você **digite o nome**. Leia o texto antes: ele diz o que se perde e se tem volta.
- Antes de cada mudança que perde algo da lista, ele guarda uma cópia por 30 dias. Veja [Fiz besteira, e agora?](desfazer.md).
- Cada ação fica em **Acessos**, com o alvo.

## Toda semana

1. **Salvar snapshot**, com senha, e guarde fora da máquina do painel. As cópias do **Recuperar** ficam na mesma máquina: se ela se perder, vão junto.
2. Olhe as falhas e o cartão **Observação**.
3. Anote no caderno o que mudou.

## Quando alguém sai

A credencial do painel é uma só. Quem a teve continua podendo entrar até você trocar. No mesmo dia:

1. Troque a [credencial do painel](copia-e-segredos.md#a-credencial-do-painel-web). Todas as sessões se encerram.
2. Em **Agentes de IA**, revogue ou gire cada chave que a pessoa usava.
3. Troque o [token de cada servidor](copia-e-segredos.md#um-token-de-servidor-vazou) que a pessoa viu, e o [do relay](copia-e-segredos.md#o-token-do-relay). Um snapshot no PC dela tem todos.
4. Troque as senhas de portais guardadas em **Segredos**.
5. Tire o acesso dela às máquinas (SSH, área de trabalho remota), ao provedor, ao domínio, ao n8n e ao GitHub.
6. Olhe **Acessos** dos últimos dias.

## O que isto não impede

O que está acima evita engano. Não segura quem tem a credencial e quer fazer mal: essa pessoa pode apagar tudo pela máquina, cópias inclusive. O que protege desse caso está fora do painel:

- um snapshot recente, com senha, num lugar que só o dono abre;
- a credencial só com quem opera; para um cliente, dê um [link](painel-web.md#dar-um-link-a-um-cliente), nunca a credencial;
- no GitHub, a branch `main` protegida, para que nada entre sem revisão. Só o dono do repositório liga isso: **Settings**, **Rules**, **New branch ruleset**, com **Require a pull request before merging** e **Block force pushes**.
