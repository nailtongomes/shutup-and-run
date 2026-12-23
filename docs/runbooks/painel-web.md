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
2. Escolha o servidor, escreva o nome do cliente e por quantos dias o link vale.
3. Marque o que ele pode: ver as próximas execuções, antecipar uma repetição, ver o log, ver a tela, controlar a tela, cancelar.
4. **Criar link** e copie na hora: ele não aparece de novo.

O link mostra **todas** as tarefas daquele servidor. Use um servidor por cliente. O log vai inteiro: não marque **ver o log** se o robô imprime senhas.

Vazou, ou acabou o contrato? **Girar** faz um link novo e para o antigo; **Revogar** encerra.

## Ligar uma IA

Na mesma página, em **Agentes de IA (MCP)**, crie uma chave e use **Copiar comando do Claude Code**. A IA só lê: não cancela, não inicia e não muda nada.

## Saber se um script de fora rodou

No fim do script, em qualquer máquina:

```bash
curl -fsS -m 10 "https://painel.example.com/beat?script=importa-nf&machine=$(hostname)&event=done&ok=true"
```

```powershell
Invoke-RestMethod -TimeoutSec 10 "https://painel.example.com/beat?script=importa-nf&machine=$env:COMPUTERNAME&event=done&ok=true"
```

**Sinais de vida**, no topo do painel, mostra quem rodou e quem calou. O endereço é público: não ponha dado de cliente no nome do script.

## Se falhar

| O que aparece | Faça |
| --- | --- |
| Sem botões de tela | Falta `MONITOR_SCREEN_URL` no `.env`. Acrescente e rode `docker compose up -d`. |
| Um servidor não responde só no painel | Ele está num endereço da sua rede local. Dê a ele um relay com **+ Novo servidor**. |
| O link do cliente está pausado | O endereço ou o token do servidor mudou. Confira que é o mesmo cliente e clique em **Confirmar o link**. |
| Perdeu a credencial | Rode o `web-credential` de novo. As sessões abertas se encerram. |

Detalhes: [MONITOR-WEB.md](../MONITOR-WEB.md).
