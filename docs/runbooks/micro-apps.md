# Publicar um micro app

Um serviço pequeno que fica sempre no ar: converter PDF, uma página de captação, uma API de protótipo. Ele ocupa uma vaga de um servidor Linux seu e atende em um caminho do seu domínio, como `https://apps.example.com/pdf`. Precisa do painel web e do servidor na `1.5.0` ou mais nova ([como atualizar](atualizar.md)).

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
2. Escolha o servidor, o nome (que é o caminho: `pdf` vira `/pdf`) e a imagem, já publicada no ghcr.io ou no Docker Hub, em qualquer linguagem.
3. Escolha quem entra: **só com usuário e senha**, ou **qualquer pessoa com o endereço**.
4. Se o app precisa de variáveis, escreva uma por linha: `NOME=valor`.
5. Clique em **Publicar**. Se a imagem não estiver na lista do servidor, a tela oferece **Liberar e continuar**.

**Conferir:** o cartão do app fica **no ar** e mostra o endereço. Abra e entre.

## O que o app precisa ter

- **Escutar em `0.0.0.0`,** na porta que a imagem declara (`EXPOSE`) ou na variável `PORT`. Sem nenhuma, a porta é 8000. Dá para informar outra em **Porta, limites e comando**.
- **Guardar o que importa em `/data`.** Só essa pasta continua lá depois de reiniciar ou trocar de versão. Um SQLite vai em `/data/app.db`.
- **Funcionar em um caminho.** Ele recebe `/pdf/entrar` como `/entrar`, e o caminho em `SHUR_APP_PATH` e no cabeçalho `X-Forwarded-Prefix`. Prefira links relativos (`entrar`, não `/entrar`). O painel corrige redirecionamentos, cookies e arquivos pedidos na raiz, mas alguns programas prontos só funcionam no seu próprio domínio e não servem aqui.

## No dia a dia

| Quero | Clique |
| --- | --- |
| Subir uma versão nova | **Mudar**, escreva a nova imagem (ou a mesma, para buscar de novo) e **Trocar versão**. São alguns segundos fora do ar. Se a nova não responder, a anterior volta sozinha e o cartão mostra o motivo |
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
