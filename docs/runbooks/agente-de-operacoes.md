# Um agente de IA para a operação do dia

[Todos os runbooks](README.md) · [Referência](../MONITOR-WEB.md#an-operations-agent-0411) (em inglês)

**Quando usar:** você quer perguntar no celular "o robô da Acme rodou hoje?", receber o log ou um print num link e resolver o problema pequeno sem abrir o painel.

## Preparar, uma vez

1. [Atualize](atualizar.md) o painel e os servidores para a 0.4.11 ou mais nova.
2. No painel, **Links de clientes e acessos**, **Agentes de IA (MCP)**, clique em **Agente de operações**. As opções dele ficam marcadas. Desmarque o que não quiser.
3. Clique em **Criar chave** e conecte o agente com ela. A chave aparece uma vez: guarde como uma senha.
4. Para ele testar scripts, escreva a etiqueta `sandbox` nos servidores em que pode: **Editar servidor**, **Etiquetas**. Sem ela, ele não roda nada em lugar nenhum.

**Confira:** pergunte "quais servidores estão respondendo?".

## O que pedir

| Você diz | O que acontece |
|---|---|
| "O robô de extração da Acme rodou hoje?" | Ele procura por essas palavras em todos os servidores. Responde se está rodando, como foram as 3 últimas execuções, por que uma falhou e quando é a próxima |
| "Me manda o log da última" | Vem um link. Abra e clique em **Ver o log**: dá para salvar |
| "Quero acompanhar o que ele está imprimindo" | Vem um link que mostra o log ao vivo até a tarefa terminar |
| "Me manda um print da tela" | Vem um link com a imagem. No Linux, só enquanto a tarefa roda |
| "Pausa essa repetição por 2 horas" | Ela para de iniciar e volta sozinha. Sem as horas, fica parada até alguém retomar |
| "Adianta a próxima" ou "roda de novo" | A repetição começa na próxima vaga, ou o pedido vai de novo, igual |
| "Limpa o disco do servidor X" | Apaga imagens sem uso e logs antigos; o que está rodando continua (servidor anterior à 1.0.0: só com nada rodando) |
| "Algum script de fora parou de dar sinal?" | Ele lista os que sumiram, atrasaram ou falharam |
| "Escreve um script que testa se o site Y responde do servidor X" | Ele mostra o script e espera o seu ok. Depois roda no `sandbox`, te dá o link ao vivo e lê o resultado |

Se um servidor não respondeu, ele diz qual. Isso não é o mesmo que "não rodou".

## O que ele vê

- **Logs e prints dos robôs: não vê.** Só repassa o link. O link de uma tarefa que terminou abre uma vez, em até 10 minutos. Quem tiver o link vê o conteúdo, então mande só para quem precisa.
- **A saída dos scripts que ele mesmo testou: vê.** Ela vai para a empresa da IA. Não teste com senha nem dado de cliente.
- **Nomes de servidores e de tarefas: vê.**
- **Os valores em Segredos: nunca.** Eles também não são preenchidos nos scripts dele.

Ele não muda variáveis nem scripts dos robôs, não atualiza nem reinicia servidor. Pausar um servidor inteiro, ler logs, publicar micro apps e [compartilhar arquivos por link](compartilhar-arquivos.md#pedir-ao-agente-de-ia) ficam desmarcados.

## Sandbox: Linux e Windows

| | Linux | Windows |
|---|---|---|
| Onde roda | Num contêiner limpo | Direto na máquina, com o usuário dela |
| O que ele alcança | A internet e a rede do servidor | Também os arquivos e programas desse usuário |
| Arquivos que ele grava | Somem quando termina | Ficam no disco, se forem gravados fora da pasta temporária do script |

O agente é orientado a mostrar o script e esperar o seu ok, mas quem garante a pergunta é o aplicativo da IA. Prefira um que peça confirmação antes de cada ação. São no máximo 60 testes por hora, de 15 minutos e 512 MB cada, se ele não pedir outro valor.

A etiqueta `sandbox` vale só para o agente, e a `scripts`, só para [os seus sistemas](rodar-scripts.md). Um servidor pode ter as duas.

## Se falhar

| O que aparece | O que fazer |
|---|---|
| Ele diz que não tem a ferramenta | Marque a opção na linha da chave, em **Agentes de IA (MCP)**. Alguns aplicativos só veem a mudança depois de reconectar |
| "no server has the label sandbox" | Escreva a etiqueta no servidor |
| "Este log já foi visto, ou o prazo do link acabou" | Peça outro link |
| O log tem só as últimas linhas | O servidor é anterior à 0.4.11, ou a tarefa terminou há mais de 7 dias |

**Vazou a chave?** **Girar** faz outra, e a antiga para na hora. Tudo o que o agente fez está em **Acessos**.
