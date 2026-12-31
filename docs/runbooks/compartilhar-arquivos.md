# Compartilhar arquivos por link

[Runbooks](README.md)

**Quando:** você quer mandar um arquivo para alguém, receber um, ou pedir ao agente de IA que faça isso.

**Precisa de:** painel web e pelo menos um servidor na `1.9.0`. Não há nada para ligar.

## Mandar um arquivo

1. No painel web, **Arquivos compartilhados**, no topo.
2. Escolha o arquivo, de até 100 MB. O resto já vem preenchido: 7 dias, 3 downloads, sem senha. Mude se quiser.
3. **Enviar e criar o link**. Copie na hora: ele não aparece de novo.

A pessoa vê uma página com um botão, sem o nome do arquivo. Se pôs senha, mande a senha por outro meio: o link no e-mail, a senha no WhatsApp.

O arquivo fica em um dos seus servidores, onde os robôs não leem, e é apagado um dia depois que o link acaba, ou na hora se você clicar em **Cancelar**.

## O cliente diz que o link acabou

**Arquivos compartilhados**, **Prorrogar** na linha dele. Diga por quantos dias a partir de agora e quantos downloads a mais. O endereço é o mesmo: não precisa mandar outro. Isso vale por um dia depois que o link acabou: passado esse dia, o arquivo já foi apagado, e é preciso enviar de novo. O link de um arquivo de robô pode ser prorrogado por 7 dias.

## Receber um arquivo

1. **Arquivos compartilhados**, **Novo link para receber**.
2. Escreva para que serve (só você vê), quantos arquivos e por quantos dias, e clique em **Criar link**.
3. Mande o link. A pessoa vê só uma página de envio.

O que chegar aparece em **Recebidos**, por 30 dias. Nada confere o que veio: abra com o mesmo cuidado de um anexo de e-mail.

## Pedir ao agente de IA

Uma vez: em **Links de clientes e acessos**, **Agentes de IA (MCP)**, marque **compartilhar arquivos por link, inclusive os dos robôs** na chave dele. A tela avisa o que isso libera: ele lê os nomes dos arquivos de todos os robôs e pode criar link de qualquer um.

| Você diz | O que ele faz |
| --- | --- |
| "Salve isto em CSV e me dê o link" | Guarda o texto, até 1 MB, e devolve o link |
| "Mande este PDF por link, com senha" | Envia o arquivo que está com ele, até 100 MB, e devolve o link |
| "Me dê o link da planilha que o robô de notas gerou hoje" | Acha o arquivo na pasta do robô e cria o link |
| "Prorrogue o link da Acme por mais 5 dias" | Só os links que ele mesmo criou |

O link de um agente dura no máximo 7 dias. Todos aparecem em **Arquivos compartilhados**, com o nome do agente, e você cancela qualquer um.

## Quando não dá

| O que aparece | O que fazer |
| --- | --- |
| Nenhum servidor guarda arquivos compartilhados | Atualize um servidor para a `1.9.0`, ou ligue **Arquivos dos robôs** nele, em **Limite e limpeza** |
| `FILES_FULL` | Os arquivos compartilhados encheram o espaço daquele servidor, ou o disco está baixo. Cancele links antigos, escolha outro servidor, ou aumente o limite em **Limite e limpeza** |
| O envio para no meio, ou erro `413` | O proxy na frente do painel limita o tamanho: 100 MB no plano grátis da Cloudflare, 1 MB no nginx até você mudar `client_max_body_size` |
