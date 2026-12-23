# Servidor Linux novo

[Runbooks](README.md)

**Quando:** você tem uma máquina Ubuntu (VPS, dedicada ou VM) e quer que ela rode seus robôs em contêineres.

**Precisa de:** acesso root e um relay seu no monitor. Sem relay, veja [o jeito com porta aberta](#sem-relay-com-porta-aberta).

## Passos

1. No monitor, no cartão do relay, clique em **+ Novo servidor**. Informe um nome (`servidor-1`) e as imagens que ele pode rodar (`ghcr.io/voce/robo`). Clique em **Gerar a linha**.
2. Copie a linha na hora: ela aparece uma vez e leva segredos.
3. No servidor, cole a linha no terminal. Ela instala o que faltar (Docker incluso) e termina com um resumo.
4. Se a imagem é privada, no servidor: `sudo docker login ghcr.io -u VOCE`, com um token só de leitura.
5. No monitor, no cartão do servidor, clique em **Preparar imagem** e espere ficar pronta. O servidor não baixa imagem sozinho na hora da tarefa.
6. Se vai usar horários marcados, acerte o fuso: `sudo timedatectl set-timezone America/Sao_Paulo` e `sudo systemctl restart shutup-and-run`.

## Confira

- O resumo da instalação diz `relay: connected`.
- `sudo shutup-and-run doctor` não tem linha com falha.
- O servidor aparece no monitor com as vagas dele.

Agora [publique o robô](robo.md).

## Se falhar

| O que aparece | Faça |
| --- | --- |
| `REACH_NOT_CONNECTED` | O servidor não alcança o relay. Teste `nc -vz relay.example.com 7000`. Ele continua tentando sozinho. |
| `REACH_REFUSED` | A linha é antiga ou de outro relay, ou o relay está desatualizado. Gere outra linha. |
| `SLOTS_EXCEED_MEMORY` | Há mais vagas do que memória. O `hint` diz o número certo. |
| Parou no meio do download | Rode a mesma linha de novo. Num link ruim: [link lento](../SERVER.md#a-slow-link). |

## Sem relay, com porta aberta

Troque a imagem e o IP de quem vai enviar tarefas:

```bash
curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh \
  | sudo SHUTUP_AND_RUN_PROFILE=server \
         SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/voce/robo \
         SHUTUP_AND_RUN_ALLOW_FROM=203.0.113.20 bash
```

Libere a porta 8787 também no firewall do provedor, só para esse IP. No monitor, use **+ Adicionar servidor** com o endereço `https://IP:8787`, o token (`sudo shutup-and-run config get token --reveal`) e a impressão digital que a instalação mostrou.

Detalhes: [SERVER.md](../SERVER.md).
