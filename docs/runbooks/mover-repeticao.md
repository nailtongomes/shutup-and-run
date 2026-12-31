# Mover uma repetição para outro servidor

Para testar um robô onde há IP residencial, ou deixá-lo de vez em outro servidor. Precisa do painel e dos dois servidores na `0.4.14` ou mais nova ([como atualizar](atualizar.md)).

## Testar lá

1. Escolha o servidor onde o robô está e, na linha da repetição, clique em **Mover**.
2. Escolha o destino. As etiquetas aparecem ao lado do nome, e um servidor que não pode receber diz o motivo.
3. Deixe **Testar lá** e clique em **Mover**. Se o robô estiver rodando, escolha antes entre esperar a execução terminar e cancelar.
4. Acompanhe em **Repetições mudando de servidor**, no topo da página. Pode fechar a página.
5. Quando decidir: **Voltar para** traz de volta e remove a cópia; **Deixar em** remove a original.

O teste não tem prazo: a original fica pausada até você decidir.

## Mover de vez

É igual, com **Mover de vez** no passo 3. A original só é removida quando o outro servidor já está com a repetição.

## Robô que guarda arquivos

Os [arquivos dele](arquivos-dos-robos.md) vão junto, até 50 MiB (painel na `1.2.0`, os dois servidores na `1.1.0`). O painel pausa o robô, espera a execução terminar, copia, confere e só então liga no outro servidor. Se algo falhar, ele volta a rodar onde estava.

- Só **de vez**, sem teste: na volta, ele faria de novo o que já fez lá.
- O outro servidor precisa estar com os arquivos dos robôs ligados.
- Os arquivos antigos ficam onde estavam. Apague em **Arquivos dos robôs** quando não precisar mais. Se um dia o robô voltar para esse servidor, a pasta antiga precisa ter sido apagada antes.

## O que vai e o que fica

| Vai junto | Fica no servidor antigo |
|---|---|
| Imagem, comando, variáveis e senhas, memória, callback, horário, cliente | Histórico, logs e arquivos gerados |

- As senhas passam de um servidor para o outro sem aparecer na tela.
- **O n8n cria essa repetição?** Troque o servidor lá também, ou ela será criada de novo no antigo.
- O link de cliente **por nome** acompanha. O link de **um servidor só** não.
- Repetição pausada continua pausada lá.

## Quando não dá

| Mensagem | O que fazer |
|---|---|
| Atualize para a 0.4.14 | Atualize aquele servidor. |
| Outro sistema | Imagem roda no Linux e script no Windows. Não há conversão. |
| Já tem uma repetição com este nome | Pare ou renomeie a de lá. |
| A imagem ainda não está em… | **Preparar a imagem em…**, espere e clique em **Mover** de novo. |
| O outro servidor não permite esta imagem ou script | Clique em **Liberar … e continuar**, na própria tela. Servidor antes da `1.4.0`: atualize-o, ou inclua na própria máquina ([configuração](../CONFIGURATION.pt-BR.md)). |
| Este robô guarda mais de 50 MiB em… | Apague o que não precisa, ou mude à mão: [Arquivos dos robôs](arquivos-dos-robos.md#mudar-de-servidor). |
| … já tem arquivos deste robô | Veja em **Arquivos dos robôs** de lá e apague a pasta, se for antiga. |
| Outra repetição do mesmo robô usa os mesmos arquivos | Deixe uma repetição só antes de mover. |
| Sem resposta válida há… | O painel continua tentando. No pior caso ela fica pausada nos dois, nunca rodando em dobro. |
