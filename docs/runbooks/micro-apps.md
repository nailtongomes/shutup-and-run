# Publicar um micro app

Um serviço pequeno que fica sempre no ar: converter PDF, uma página de captação, uma API de protótipo. Ele ocupa uma vaga de um servidor Linux seu e atende em um caminho do seu domínio, como `https://apps.example.com/pdf`. Precisa do painel web e do servidor na `1.5.0` ou mais nova; código do GitHub e agente de IA precisam da `1.6.0` ([como atualizar](atualizar.md)).

Você não escreve Docker Compose nem mexe no proxy a cada app. Isso é feito uma vez.

## Uma vez só: o endereço

1. Escolha um nome só para os apps, diferente do nome do painel. Aqui, `apps.example.com`.
2. Aponte esse nome para a máquina do painel, do mesmo jeito que o do painel. No Cloudflare com túnel, é mais um **Public hostname**, para o mesmo destino do painel.
3. No Caddyfile, cole o bloco e recarregue o Caddy:

   ```text
   apps.example.com {
   	reverse_proxy 127.0.0.1:8789
   }
   ```

   Se o túnel já entrega ao Caddy em HTTP, escreva `http://apps.example.com`, como no bloco do painel.
4. No painel, abra **Micro apps**, **Endereço dos apps**, escreva `apps.example.com` e salve.

**Conferir:** abra `https://apps.example.com/`. Deve aparecer "Não há nada aqui". Se aparecer a tela de login do painel, o nome salvo no passo 4 não é o que o proxy entrega.

## Publicar

1. Em **Micro apps**, clique em **Novo app**.
2. Escolha o servidor e o nome, que é o caminho: `pdf` vira `/pdf`.
3. Escolha o que vai rodar:
   - **Código Python do GitHub:** o repositório, como `acme/pdf`, ou o endereço de uma pasta dele. Sem Dockerfile.
   - **Uma imagem já publicada** no ghcr.io ou no Docker Hub, em qualquer linguagem.
4. Escolha quem entra: **só com usuário e senha**, ou **qualquer pessoa com o endereço**.
5. Se o app precisa de variáveis, escreva uma por linha: `NOME=valor`.
6. Clique em **Publicar**. Se a imagem não estiver na lista do servidor, a tela oferece **Liberar e continuar**.

**Conferir:** o cartão do app fica **no ar** e mostra o endereço. Abra e entre. Com código, o primeiro início instala as bibliotecas e pode levar alguns minutos.

**Para testar agora,** use este exemplo, um bloco de notas com FastAPI e SQLite:

```text
https://github.com/nailtongomes/shutup-and-run/tree/main/examples/micro-app
```

## Código do GitHub

- **O que ele inicia:** `main.py`, `app.py` ou `server.py`, com um `app` do FastAPI ou do Flask, ou qualquer programa que escute na porta de `PORT`. Outro início vai em **Porta, limites e comando**, um argumento por linha.
- **Bibliotecas:** as do `requirements.txt`. Fixe as versões (`fastapi==0.115.6`) para a próxima publicação ser igual a esta. A imagem não tem compilador: uma biblioteca sem versão pronta para Alpine não instala, e nesse caso use uma imagem sua.
- **Atualizar:** **Mudar** e **Trocar versão**, sem alterar nada, buscam o código mais novo.
- **Repositório privado:** no GitHub, em **Settings, Developer settings, Fine-grained tokens**, crie uma chave só para os repositórios que quiser, com **Contents, Read-only**. No painel, em **Micro apps, Contas do GitHub**, informe a conta e a chave. Ela fica só no painel.

## Deixar um agente de IA publicar

O agente escreve o código em um repositório seu, com o acesso ao GitHub que ele já tem, e pede ao painel para publicar.

1. Em **Editar servidor**, escreva a etiqueta `apps` no servidor que pode receber. Prefira um que não seja a máquina do painel.
2. Em **Micro apps, Contas do GitHub**, adicione a conta de onde ele pode publicar. Sem isso, ele não publica código nenhum.
3. Em `/web`, em **Agentes de IA**, crie uma chave com **publicar micro apps** marcado, e conecte o agente como a tela mostra.
4. Peça: *"Faça uma página que junta dois PDFs, publique como `pdf` com senha e me mande o endereço."*

O painel garante, mesmo que o agente peça outra coisa:

| Ele pode | Ele não pode |
| --- | --- |
| Publicar até 3 apps, só nos servidores com a etiqueta `apps` | Ver ou mexer nos seus apps, nem nos de outra chave |
| Usar código das contas que você informou, ou uma imagem já liberada | Liberar imagem, rodar um comando avulso, ou usar um commit ou pull request de outra pessoa |
| Atualizar, parar, iniciar e remover os que ele criou, com os dados | Aumentar memória, CPU ou dados: isso é com você, em **Mudar** |
| Ler o estado e o fim do log deles | Ler o valor de uma variável, ou a chave do GitHub |

Sem você dizer que o app é aberto, ele pede login; a senha criada aparece uma vez, na resposta ao agente. Se você apagar a chave, os apps continuam no ar e passam a ser só seus.

## O que o app precisa ter

- **Escutar em `0.0.0.0`,** na porta que a imagem declara (`EXPOSE`) ou na variável `PORT`. Sem nenhuma, a porta é 8000. Dá para informar outra em **Porta, limites e comando**.
- **Guardar o que importa em `/data`.** Só essa pasta continua lá depois de reiniciar ou trocar de versão. Um SQLite vai em `/data/app.db`.
- **Funcionar em um caminho.** Ele recebe `/pdf/entrar` como `/entrar`, e o caminho em `SHUR_APP_PATH` e no cabeçalho `X-Forwarded-Prefix`. Prefira links relativos (`entrar`, não `/entrar`). O painel corrige redirecionamentos, cookies e arquivos pedidos na raiz, mas alguns programas prontos só funcionam no seu próprio domínio e não servem aqui.

## No dia a dia

| Quero | Clique |
| --- | --- |
| Subir uma versão nova | **Mudar**, escreva a nova imagem ou o repositório (o mesmo busca o mais novo) e **Trocar versão**. São alguns segundos fora do ar. Se a nova não responder, a anterior volta sozinha e o cartão mostra o motivo |
| Mudar memória, CPU, porta ou variáveis | **Mudar**. O valor das variáveis nunca é mostrado de volta |
| Trocar a senha, ou abrir para todos | **Acesso** |
| Ver o que ele imprimiu | **Log** |
| Guardar uma cópia dos dados | **Baixar dados**. O app para por um instante, para o banco vir inteiro |
| Liberar a vaga sem perder nada | **Parar**. Os dados ficam |
| Apagar | **Remover**, e escreva o nome. Os dados vão junto, sem volta |

## Um sistema meu chamar o app

Mande o usuário e a senha do app em cada chamada:

```bash
curl -u acme:SENHA -F arquivo=@contrato.pdf https://apps.example.com/pdf/converter
```

Dez senhas erradas do mesmo endereço em 15 minutos fazem esperar o resto desse tempo.

## Se falhar

| O que aparece | O que fazer |
| --- | --- |
| Não iniciou, "ends by itself" | Abra o **Log**: falta uma variável, ou o programa quebrou |
| Não iniciou, "libraries could not be installed" | O fim do log diz qual biblioteca. Sem versão pronta para Alpine, publique uma imagem sua |
| O GitHub diz que não existe | Confira o nome. Se for privado, a conta precisa de uma chave em **Contas do GitHub** que alcance esse repositório |
| Não iniciou, não responde na porta | Informe a porta certa, e faça o programa escutar em `0.0.0.0` |
| Caindo e reiniciando | Leia o **Log**. Se for falta de memória, aumente em **Mudar** |
| Parado: limite de dados | Aumente em **Mudar** e inicie, ou baixe os dados e apague o que sobra |
| Página sem cores ou imagens | O app monta endereços na raiz. Configure nele o caminho (`SHUR_APP_PATH`) |
| Não cabe mais nenhum | Pare um app, ou dê mais vagas ao servidor em **Capacidade**. Uma vaga sempre fica para os robôs |
| O servidor não aparece para escolher | Atualize-o. Windows não recebe micro apps |

## O que convém saber

- **Uma versão anterior não traz os dados de volta.** Se a nova mudou o banco, baixe os dados antes de trocar.
- **Não há cópia automática para fora da máquina.** Se o servidor for perdido, os dados do app também são.
- **Os apps dividem o mesmo domínio no navegador.** A página de um pode ler o que outra guarda no navegador. Está bem para apps seus. Não ponha ali um programa em que você não confia, nem algo crítico como uma assinatura digital.
- **O app acessa a internet e a rede do servidor,** como um robô. Evite usar a máquina do painel para um código que você não leu.
- **O painel é o caminho dos apps.** Com ele parado, os apps continuam ligados, mas o endereço não responde.
