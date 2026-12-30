# Painel web e link do cliente

[Runbooks](README.md)

**Quando:** você quer abrir o monitor de qualquer lugar, dar um link a um cliente ou ligar uma IA aos seus servidores.

**Precisa de:** uma máquina com Docker e Caddy (ou cloudflared), e dois nomes seus: um para o painel e outro só para as telas.

## Montar

1. Na máquina:

   ```bash
   mkdir monitor && cd monitor
   curl -fsSLO https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/monitor/compose.yml
   echo 'MONITOR_SCREEN_URL=https://tela.example.com' > .env
   docker compose up -d
   docker compose exec monitor /shutup-and-run monitor web-credential --dir /data
   ```

   O último comando mostra a credencial **uma vez**. Guarde no seu gerenciador de senhas.

2. No Caddy:

   ```
   painel.example.com {
   	reverse_proxy 127.0.0.1:8789
   }
   tela.example.com {
   	reverse_proxy 127.0.0.1:8790
   }
   ```

3. No monitor do seu PC, **Salvar snapshot**, com senha. No painel, entre com a credencial e use **Restaurar snapshot**.

**Confira:** os servidores aparecem no painel, e **Assumir controle** abre uma tela.

## Dar um link a um cliente

1. No topo do painel, abra **Links de clientes e acessos**.
2. Escreva o nome do cliente. Em **Mostra**, deixe **as tarefas do cliente, em todos os servidores** e escreva como começam os `job_key` dele, por exemplo `Acme_`. Clique em **Prévia** e confira a lista. Por fim, diga por quantos dias o link vale.
3. Marque o que ele pode: ver as próximas execuções, antecipar uma repetição, ver o log, ver a tela, controlar a tela, cancelar.
4. **Criar link** e copie na hora: ele não aparece de novo.

O cliente vê só as tarefas que começam com o nome dele, sem o nome do servidor e sem saber de outros clientes. `Acme_` e `acme_` são diferentes. Uma tarefa sem `job_key` não aparece para ninguém. Se um servidor é de um cliente só, você pode escolher **tudo de um servidor**. O log vai inteiro: não marque **ver o log** se o robô imprime senhas.

Vazou, ou acabou o contrato? **Girar** faz um link novo e para o antigo; **Revogar** encerra.

## Ligar uma IA

Na mesma página, em **Agentes de IA (MCP)**, dê um nome, marque o que ela pode fazer e use **Criar chave** e **Copiar comando do Claude Code**. **Mandar um print da tela** já vem marcado. Sem mais nada, a IA só lê.

| Você marca | Você pede à IA |
|---|---|
| **mandar um print da tela** | "Me manda um print do Robô 3" ou "um print da VM" |
| **antecipar uma repetição** | "Antecipa as guias da Acme" |
| **rodar um pedido de novo** | "Roda de novo aquela tarefa que falhou" |
| **ver a tela** | "Me manda o link da tela do Robô 3" |
| **ver o log** | "O que esse robô imprimiu no fim?" |
| **cancelar** | "Cancela a tarefa que travou" |
| **pausar e retomar um servidor** | "Pausa a VM, vou mexer nela" e depois "pode retomar" |
| **mandar um arquivo de um servidor Windows** | "Me manda a planilha que o robô gerou" |

Sem marcar nada, ela também responde "o que roda hoje à noite?" e "o que falhou hoje?".

- Rodar de novo vale para o que foi enviado ou salvo neste monitor. O que o n8n enviou precisa ser salvo como pedido antes.
- Uma tarefa que roda duas vezes pode entregar o mesmo documento duas vezes. A IA é avisada disso; confira o que ela propõe.
- Cada ação fica no registro de acessos, no fim da página. São no máximo 30 por hora por chave.
- O print vem num link. Abra e clique em **Ver o print**: ele aparece uma vez, e o link vale 10 minutos. **Salvar a imagem** guarda no celular; se perdeu, peça outro. A IA não vê a imagem: conte a ela o que apareceu.
- O arquivo também vem num link, com o botão **Baixar o arquivo**: uma vez, em até 10 minutos. Ele sai da pasta que a VM compartilha; se a IA disser que não há pasta, rode na VM `shutup-and-run config set local_outputs C:\robos\saida --apply`. A IA lê os nomes dos arquivos, não o conteúdo.
- Um servidor pausado fica pausado até alguém retomar. Enquanto isso, as repetições dele esperam, e o que o n8n enviar é recusado, não guardado.

### Se a IA pede para entrar, em vez de pedir uma chave (ChatGPT)

1. Crie a chave como acima.
2. No aplicativo da IA, adicione um conector MCP com o endereço `https://SEU-PAINEL/mcp` e escolha OAuth. Deixe o ID e o segredo do cliente vazios.
3. Abre uma página do painel. Confira para onde ela diz que você volta e cole a chave.

Para desconectar, gire ou revogue a chave. Use uma chave para cada IA.

### Para a IA de um cliente

1. Crie o link do cliente (acima) e marque nele o que a IA também pode fazer.
2. Na linha do link, **Chave para a IA dele**, e **Copiar com mensagem para o cliente**.

Ela alcança só as tarefas daquele link e acaba junto com ele. Para ela rodar pedidos salvos, marque **a IA dele: rodar um pedido salvo** e salve o pedido com um servidor e um `job_key` que comece com o nome do cliente.

## Saber se um script de fora rodou

No fim do script, em qualquer máquina:

```bash
curl -fsS -m 10 "https://painel.example.com/beat?script=importa-nf&machine=$(hostname)&event=done&ok=true"
```

```powershell
Invoke-RestMethod -TimeoutSec 10 "https://painel.example.com/beat?script=importa-nf&machine=$env:COMPUTERNAME&event=done&ok=true"
```

**Sinais de vida**, no topo do painel, mostra quem rodou e quem calou. O endereço é público: não ponha dado de cliente no nome do script.

## Receber avisos no WhatsApp ou no e-mail

O painel avisa um endereço seu, e o n8n repassa. Funciona com a página fechada.

1. No n8n, crie um fluxo com um nó **Webhook** (método `POST`) e, depois dele, o nó que manda a mensagem. O texto pronto está em `{{ $json.body.text }}`.
2. Ative o fluxo e copie o endereço de **produção** do Webhook.
3. No painel, em **Links de clientes e acessos**, cole em **Avisos fora do painel** e clique em **Salvar e testar**.

**Confira:** a mensagem de teste chega, e a página mostra a hora do último recebido.

Ele avisa quando um servidor não responde há 3 minutos, o disco precisa de você (a limpeza do próprio servidor não bastou, ou ele parou de aceitar tarefas), uma repetição falha 3 vezes seguidas ou uma pausa sem hora para acabar passa de um dia. E avisa de novo quando volta ao normal. O que um servidor resolveu sozinho (liberou disco, cortou um log enorme) chega como um aviso só. Enquanto não houver endereço salvo, uma faixa no alto do painel lembra disso. Vão só nomes e o motivo. Se o próprio painel cair, ele não tem como avisar.

## Se falhar

| O que aparece | Faça |
| --- | --- |
| Sem botões de tela | Falta `MONITOR_SCREEN_URL` no `.env`. Acrescente e rode `docker compose up -d`. |
| Um servidor não responde só no painel | Ele está num endereço da sua rede local. Dê a ele um relay com **+ Novo servidor**. |
| O link do cliente está pausado | O endereço ou o token do servidor mudou. Confira que é o mesmo cliente e clique em **Confirmar o link**. |
| **não recebeu o aviso**, em Avisos fora do painel | O fluxo do n8n está desligado, ou o endereço é o de teste. O painel tenta de novo a cada minuto. |
| Atualizou e pediu a credencial | É a mesma de antes: ela não muda com a atualização. |
| Perdeu a credencial | Rode o `web-credential` de novo. As sessões abertas se encerram. |

Detalhes: [MONITOR-WEB.md](../MONITOR-WEB.md).
