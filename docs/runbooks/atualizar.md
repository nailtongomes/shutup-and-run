# Atualizar tudo

[Runbooks](README.md)

**Quando:** saiu uma versão nova ([releases](https://github.com/nailtongomes/shutup-and-run/releases)). O monitor avisa no topo da página e diz quais servidores estão atrasados.

**A ordem:** relay, painel e monitor, servidores, PCs de clientes.

## 1. Relay

Na pasta do relay, troque a versão na linha `image:` do `compose.yml` e rode:

```bash
sudo docker compose up -d
sudo docker compose logs relay | head -3     # a primeira linha diz a versão
```

Os PCs reconectam sozinhos em segundos. Sem Docker: `sudo shutup-and-run upgrade`.

## 2. Painel web e monitor

Painel: o aviso no topo da página tem o comando pronto. Copie e rode na pasta do `compose.yml` dele. À mão é o mesmo: troque a versão em `image:` e rode `docker compose pull && docker compose up -d`. Os dados ficam no volume.

**A credencial continua a mesma.** Não rode o `web-credential` depois de atualizar: ele cria outra e desconecta todo mundo. A partir da 0.4.8 você nem precisa entrar de novo; ao vir de uma versão anterior, entre uma vez com a credencial de sempre.

Monitor no seu PC Windows: rode a linha de instalação de novo.

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

## 3. Servidores

No monitor, clique em **Atualizar todos** e confirme. Vai um de cada vez, começando pelos que estão livres. O que estiver ocupado é pausado, espera as tarefas terminarem, atualiza e volta a receber tarefas. O primeiro que falhar para os demais.

Para um só: abra o servidor e clique em **Atualizar**.

Acompanhe em **Atualizações**, no topo. Pode fechar a página. Se o monitor roda no seu PC, deixe o PC ligado até terminar.

Ou na máquina: `sudo shutup-and-run upgrade` (no Windows, sem `sudo`). Se a versão nova não responde, a anterior volta sozinha e o cartão avisa.

## 4. Servidor Windows anterior à 0.3.14

Ele ainda não se atualiza de longe. O botão **Atualizar** mostra a linha: rode-a **uma vez** na VM, no PowerShell, com o usuário que fica logado, sem scripts rodando. A configuração e o token ficam. Dali em diante, vale o passo 3. Até lá, **Atualizar todos** o deixa de fora e diz o nome dele.

## 5. PCs de clientes

O cliente roda a linha de instalação que já recebeu, quando puder. Ela mantém a configuração. Num PC que só empresta a internet é igual.

## Confira

Todos os cartões mostram a mesma versão, e o `doctor` de cada máquina não tem linha com falha.

## Se falhar

| O que aparece | Faça |
| --- | --- |
| As tarefas não terminaram em 6 horas | O servidor voltou a receber tarefas sem atualizar. Veja qual não termina e tente de novo. |
| `UPGRADE_UNKNOWN` | O servidor não alcança o github.com. Confira a rede dele. |
| `UPGRADE_UNAVAILABLE` | Atualize na própria máquina: `sudo shutup-and-run upgrade`, ou a linha de instalação no Windows. |
| A atualização não terminou | O cartão do servidor diz o motivo, em **Detalhes da máquina**. O texto inteiro fica no servidor: `journalctl -u shutup-and-run-upgrade`. No Windows: o arquivo `upgrade.log` em `%LOCALAPPDATA%\shutup-and-run\server\upgrade`. |
| `VERSION_MISMATCH` num PC com WSL | `shutup-and-run wsl update` |
