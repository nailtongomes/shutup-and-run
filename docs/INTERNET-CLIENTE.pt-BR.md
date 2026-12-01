# Emprestar a internet desta máquina

Para o cliente que vai emprestar a conexão, ou para o assistente de IA dele. O operador mandou uma mensagem com **uma linha** que começa com `$env:SHUTUP_AND_RUN_JOIN` (Windows) ou `curl` (Android, Linux). Esta página diz o que ela faz, onde colar e como conferir, pausar e desligar. Os detalhes técnicos estão em inglês em [INTERNET.md](INTERNET.md).

## O que ela faz, e o que não faz

- Instala o shutup-and-run **só para compartilhar a internet**. Nenhuma tarefa, contêiner ou programa do operador roda nesta máquina.
- A máquina disca para fora, para o relay do operador. Ela não abre porta nenhuma para a internet; a única página local fica em `http://127.0.0.1:8788`, que só esta máquina alcança.
- Os sites que os contêineres do operador visitam veem o **IP desta conexão**.
- Ela **nunca** alcança a sua rede: impressoras, roteador, outros PCs, câmeras. Qualquer endereço da rede local é recusado.
- Ela espera, sem fechar o que já está aberto, quando você pausa, quando um notebook está na bateria abaixo de 60%, quando alguém apresenta ou joga em tela cheia, e numa rede marcada como limitada.
- Ela volta sozinha depois de reiniciar a máquina.

## Onde colar a linha

A linha leva uma senha e o token do relay: cole só nesta máquina e não a repasse.

| Máquina | Onde | Observação |
| --- | --- | --- |
| PC Windows que alguém usa | **PowerShell** normal, com o usuário dessa pessoa (menu Iniciar, "PowerShell") | Não precisa de administrador nem de WSL. Liga no logon dessa pessoa. |
| Windows sem ninguém logado (VM, servidor) | **PowerShell como administrador** | A linha tem `SHUTUP_AND_RUN_AT_BOOT = "1"`: liga no boot, como SYSTEM. |
| Celular Android | **Termux** (instalado pelo F-Droid) | Siga [ANDROID.pt-BR.md](ANDROID.pt-BR.md) para instalar os apps e não deixar a bateria matar o programa. Só empresta o Wi-Fi, a menos que você permita os dados móveis. |
| Linux | um terminal; ela pede `sudo` | Sem Docker. Cria o serviço `shutup-and-run-internet`. |

A linha baixa o programa da [página de releases](https://github.com/nailtongomes/shutup-and-run/releases/latest), confere o arquivo pelo `SHA256SUMS` (se não bater, não instala nada) e liga. Ela termina com `connected to ...` quando está conectada, ou diz o motivo e continua tentando.

## Conferir

```sh
shutup-and-run internet status
```

Diz se está conectado e quanto já passou. A página `http://127.0.0.1:8788`, aberta nesta máquina, mostra o mesmo. Se não estiver conectado, a saída traz um código (`INTERNET_RELAY_UNREACHABLE`, `INTERNET_REFUSED`, `INTERNET_WAITING`...) e uma frase com o próximo passo. Mande esse código ao operador.

O operador vê no monitor dele quando esta máquina se conecta, de qual endereço, quantas conexões e quantos contêineres usam, e quando ela cai.

## Pausar e desligar

| Para | Faça |
| --- | --- |
| pausar 1 hora | o botão na página `http://127.0.0.1:8788`, ou `shutup-and-run internet pause` (`--for 3h`, `--for day`) |
| voltar antes | `shutup-and-run internet resume` |
| desligar de vez | o botão "Parar" na página, ou `shutup-and-run internet off`. No Windows sem ninguém logado, rode como administrador. |
| esquecer também o id e a senha | `shutup-and-run internet off --forget` |

Uma pausa ou um desligamento não cortam o que já está aberto: as próximas conexões é que esperam. Para atualizar, rode a mesma linha de novo.

## Para o assistente de IA

1. Identifique a máquina (Windows com alguém usando, Windows sem ninguém logado, Android/Termux, Linux) e confira que a linha recebida é a desse tipo. As linhas do Windows começam com `$env:SHUTUP_AND_RUN_JOIN`. A de VM tem também `SHUTUP_AND_RUN_AT_BOOT`.
2. Rode a linha **sem mudar nada**, no lugar da tabela acima.
3. Rode `shutup-and-run internet status`. Conectado: termine. Senão, informe o código e a frase do `hint` ao dono da máquina e ao operador.
4. Não mostre a linha, a senha (`sars://ID:SENHA@...`) nem o token em resumos, logs ou tickets.
5. Não mude o firewall, o roteador nem as configurações de rede: não é preciso.

Riscos que o cliente aceita no contrato: [INTERNET.md, "Risks and what is left out"](INTERNET.md#risks-and-what-is-left-out).
