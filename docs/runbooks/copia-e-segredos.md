# Cópia de segurança e troca de segredos

[Runbooks](README.md)

## Guardar uma cópia

**Salvar snapshot**, no monitor ou no painel, com uma senha. O arquivo leva servidores, relays, tokens, valores e modelos e, no painel web desde a `1.8.0`, o endereço, os caminhos, os logins e as contas do GitHub dos micro apps. Sem senha, as chaves dessas contas ficam de fora. Guarde fora do PC, como um segredo. Faça de novo quando acrescentar um servidor.

O que **não** está nele: as repetições, que ficam em cada servidor, no histórico dele; os links de cliente e as chaves dos agentes de IA, que você cria de novo.

O monitor também guarda cópias sozinho, por 30 dias, para desfazer um engano: [Recuperar](desfazer.md#recuperar). Elas ficam na mesma máquina e não substituem o snapshot.

## Trocar o PC do monitor

No PC novo, `shutup-and-run monitor on` e **Restaurar snapshot**. A página mostra o que muda antes de aplicar.

**Se a máquina do painel web se perdeu:** instale o painel na nova, restaure o snapshot e aponte os nomes (o do painel, o das telas e o dos apps) para ela. Os micro apps e os dados deles continuaram nos servidores. Um snapshot com micro apps só abre na `1.8.0` ou mais nova.

## Um token de servidor vazou

1. No servidor Linux:

   ```bash
   sudo shutup-and-run config set token "$(openssl rand -hex 32)" --apply
   sudo shutup-and-run config get token --reveal
   ```

2. No monitor, **Editar** no servidor e salve o token novo.
3. Troque também no n8n ou em quem mais envia tarefas, **antes** da próxima chamada: três tokens errados banem o IP.
4. Links de cliente desse servidor ficam pausados. Em **Links de clientes e acessos**, clique em **Confirmar o link**.

Na instalação simples, com `config.toml`: [trocar o token](../RECIPES.md#rotate-the-token).

O monitor ainda guarda o token antigo nas cópias do **Recuperar** por até 30 dias. Trocado no servidor, ele não abre mais nada. Um segredo que você **não** pode trocar sai de lá apagando os arquivos da pasta `copies`, ao lado do `monitor.json`.

## A senha de um PC que empresta a internet vazou

1. No monitor, apague o valor `INTERNET_…` dele.
2. **+ Novo PC** com o mesmo id e grupo: sai uma senha nova e uma linha nova, que o cliente roda.
3. Troque a senha nas tarefas de fora do monitor.

## A credencial do painel web

```bash
docker compose exec monitor /shutup-and-run monitor web-credential --dir /data
```

Só para trocar ou se você perdeu: ela não muda quando o painel é atualizado. Todas as sessões se encerram. As chaves dos agentes de IA continuam: revogue cada uma na página.

## Um link de cliente

**Girar** faz um novo e para o antigo na hora. **Revogar** encerra.

## O token do relay

Raro, só se vazou: [atualizar, trocar senhas e remover](../SERVIDOR.pt-BR.md#atualizar-trocar-senhas-e-remover).
