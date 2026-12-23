# Sair com a internet de um cliente

[Runbooks](README.md)

**Quando:** um site só aceita o IP residencial do cliente, e seu robô roda num servidor.

**Como funciona:** o PC do cliente se conecta ao seu relay, e o robô usa o relay como proxy. Nada é aberto no PC.

## 1. O relay, uma vez só

Uma VPS com IP público, um nome DNS e as portas 7000 e 8080 liberadas. Siga [Produção numa VPS, do zero](../SERVIDOR.pt-BR.md#produção-numa-vps-do-zero-docker-cloudflare-caddy). Depois, no monitor, **+ Adicionar relay**.

## 2. O PC do cliente

1. No cartão do relay, **+ Novo PC**: um id (`cli-exemplo`), um grupo e o tipo de máquina.
2. **Copiar mensagem para o cliente** e mande. Ela leva a linha e explica como pausar.
3. O cliente cola a linha no PowerShell. Numa VM sem ninguém logado, escolha **VM Windows** no tipo e rode como administrador.

**Confira:** o PC aparece conectado no cartão do relay em alguns segundos.

## 3. O robô

1. No formulário de envio, abra **Env para contêineres** no cartão do relay.
2. Marque o PC e clique em **Pôr no envio**. A senha entra como `{{kv.INTERNET_…}}`.

Fora do monitor, a variável é:

```
HTTPS_PROXY=https://cli-exemplo:SENHA@relay.example.com:8080
```

**Confira** o IP com que a tarefa sai:

```bash
curl -x https://cli-exemplo:SENHA@relay.example.com:8080 https://api.ipify.org
```

## Se um PC cair, usar outro

Dê a mesma senha aos PCs (o mesmo **grupo**) e use os ids juntos: `vm-1+vm-2:SENHA`. O primeiro conectado é usado.

## Se falhar

| O que aparece | Faça |
| --- | --- |
| O PC diz `INTERNET_RELAY_UNREACHABLE` | A porta 7000 não está liberada, ou o relay está parado. |
| O PC diz `INTERNET_REFUSED` | A linha é antiga ou está errada. Gere outra em **+ Novo PC**. |
| O PC aparece em espera | O cliente pausou, está na bateria, em tela cheia ou numa rede limitada. O monitor diz qual. |
| O robô recebe `407` | A senha mudou. Atualize o valor no env. |
| O robô recebe `503` | O PC está desligado ou ocupado. Use dois PCs no grupo. |

## Cortar um PC

**Suspender** no monitor para na hora, sem depender do cliente. **Esquecer** remove de vez.

Para o cliente: [INTERNET-CLIENTE.pt-BR.md](../INTERNET-CLIENTE.pt-BR.md). Celular: [ANDROID.pt-BR.md](../ANDROID.pt-BR.md). Exemplos em Selenium, Playwright e outros: [INTERNET.md](../INTERNET.md#examples-curl-requests-selenium-playwright-puppeteer-node-n8n).
