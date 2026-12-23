# Rodar tarefas no PC de um cliente

[Runbooks](README.md)

**Quando:** o cliente empresta um PC com Windows 11 que alguém usa. As tarefas rodam em contêineres, com limites, e o PC é que busca o trabalho numa URL sua.

**Precisa de:** Windows 11 com WSL2, uns 8 GiB de memória, e uma [URL de poll](../API.pt-BR.md#pull) sua. O n8n serve ([exemplo pronto](../../examples/n8n/README.md)).

> O dono do PC consegue ler o token e as variáveis de cada tarefa. Mande só segredos de vida curta.

## Passos

1. Uma vez, no PowerShell como administrador, e reinicie: `wsl --install --no-distribution`
2. No PowerShell normal, com o usuário que fica logado:

   ```powershell
   irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
   shutup-and-run fit
   shutup-and-run wsl install --poll-url "https://orquestrador.example/poll?user=ana"
   ```

   Se `fit` responder `internet`, o PC é fraco para contêineres: use só [a internet dele](internet-do-cliente.md).
3. Aprove a máquina no seu orquestrador. Ela aparece com um token novo.
4. Num PC pequeno, o dono abre `http://127.0.0.1:8787/` e autoriza em **Segurança**. Só ele pode dizer sim.

## Confira

```powershell
shutup-and-run doctor
shutup-and-run demo
```

`demo` roda um contêiner de teste, com os mesmos limites de uma tarefa.

## O que a pessoa no PC precisa saber

- A página `http://127.0.0.1:8787/`, no atalho da área de trabalho, mostra o que roda e tem o botão **Pausar**.
- Uma tarefa em andamento termina mesmo com a pausa.
- Desligar o PC interrompe a tarefa. Ela é avisada como interrompida e não roda de novo sozinha.

O [FAQ](../FAQ.pt-BR.md) responde o resto, em linguagem comum.

## Se nenhuma tarefa começa

`shutup-and-run status` diz o que ele espera:

| O que aparece | Faça |
| --- | --- |
| `POLL_NOT_APPROVED` | Aprove a máquina no orquestrador. |
| `AUTHORIZATION_REQUIRED` | O dono autoriza na página local. |
| Falta memória ou disco | Feche programas. Ele volta sozinho. |
| Bateria, apresentação ou rede limitada | Ligue na tomada ou espere. Volta sozinho. |
| Pausado | `shutup-and-run resume` |
| O WSL quebrou | `shutup-and-run wsl reset` refaz e mantém a configuração. |

Detalhes: [CLIENT-PC.pt-BR.md](../CLIENT-PC.pt-BR.md) e [WINDOWS.md](../WINDOWS.md).
