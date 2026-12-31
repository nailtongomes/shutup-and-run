# VM Windows: scripts e área de trabalho

[Runbooks](README.md)

**Quando:** o trabalho precisa do Windows (um programa de desktop, Excel, um certificado) ou você quer entrar na máquina pelo painel web, sem AnyDesk nem TeamViewer. Serve para uma VM **sua**, no Proxmox por exemplo.

**Precisa de:** um relay seu no monitor. Para ver a tela, o [painel web](painel-web.md) com o segundo endereço (`MONITOR_SCREEN_URL`).

> **`SHUTUP_AND_RUN_DESKTOP` sozinho não instala.** Numa VM nova, só essa variável com a linha de instalação para com um erro que pede `SHUTUP_AND_RUN_PROFILE=server`. A linha completa vem do monitor, no passo 2.

## Passos

1. Na VM, deixe o logon automático ligado para o usuário que vai rodar os scripts. O servidor roda na sessão dele.
2. No painel ou no monitor, no cartão do relay, clique em **+ Novo servidor**:
   - informe um nome (`vm-windows-1`);
   - marque **É uma máquina Windows**;
   - marque **Abrir a área de trabalho dela pelo painel web**, se quiser a tela;
   - em endereços dos scripts, informe a pasta deles (`https://scripts.example.com/rpa/`). Deixe vazio se a VM é só para a tela.
3. Clique em **Gerar a linha** e copie na hora: ela aparece uma vez e leva segredos.
4. Na VM, abra o **PowerShell** normal, com esse usuário, e cole a linha. O Windows pede um administrador uma vez, para instalar o TightVNC.

## Confira

- A instalação termina com `desktop: ready`.
- `shutup-and-run doctor` não tem linha com falha. Ele confere também se a VM volta sozinha: logon automático, suspensão e reinício pendente do Windows Update (0.4.1). No monitor, os mesmos avisos aparecem em **Observação**.
- No painel, a página do servidor tem **Ver tela** e **Controlar tela**.

## Se já é um servidor e falta a tela

```powershell
$env:SHUTUP_AND_RUN_DESKTOP = "1"
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

A mesma linha conserta uma instalação da tela que ficou pela metade. Numa VM instalada antes da 0.3.13, ela também faz a tela mostrar uma sessão de RDP; aceite o pedido de administrador.

## Rodar um script

Envie uma tarefa com o endereço do script no lugar da imagem:

```json
{"image": "https://scripts.example.com/rpa/importar-notas.py",
 "command": ["--dia", "2026-01-31"], "timeout_secs": 1800}
```

O endereço precisa estar na lista permitida. `.py` pede o Python instalado; `.ps1`, `.cmd`, `.bat` e `.exe` não. Quando o script termina, tudo o que ele abriu é encerrado. Para repetir ou agendar: [publicar e repetir](robo.md).

## Rodar um script que já está na VM

Para rodar pelo monitor um `.py`, `.bat` ou `.ps1` que já existe na máquina (0.3.16).

1. **Na VM**, uma vez só, informe a sua pasta. Pode ser qualquer uma, e só o que está nela pode rodar:

   ```powershell
   shutup-and-run config set local_scripts "C:\robos\scripts" --apply
   ```

   O monitor monta essa linha com o seu caminho em **Scripts** > **Usar outra pasta**, e lembra dele. Numa VM nova, preencha a pasta em **+ Novo servidor** e ela já vai na linha de instalação. Para trocar depois, rode a linha com o novo caminho.

2. **No monitor**, abra o servidor e clique em **Scripts**.
3. No script, clique em **Executar…**. Preencha os argumentos, se houver, e marque as outras VMs que também devem rodar.
4. Clique em **Executar** e confirme. O resultado de cada VM aparece na mesma tela, com o **Log**.

Para não precisar lembrar do comando, dê um nome e uma nota e clique em **Salvar comando**. Ele fica em **Comandos salvos**.

Embaixo de cada script e de cada comando salvo aparece a última execução: quando foi e se deu certo. Um script que já está rodando numa VM não começa de novo nela; para permitir, marque **Permitir outra execução ao mesmo tempo no mesmo servidor**.

O script roda na pasta em que está e com o usuário logado. Se você editar o arquivo na VM, a próxima execução já usa a versão nova. O botão **Scripts** só aparece em VM na versão 0.3.16 ou mais nova, com a pasta definida.

### Atualizar um script sem entrar na VM

1. No monitor, em **Scripts**, abra **Baixar um script para a pasta**, cole o endereço e marque as VMs. Serve qualquer endereço que a VM alcance; no GitHub, use o do botão **Raw**.
2. Em **Salvar como**, escreva a pasta e o nome se o arquivo não fica na raiz, como `fiscal/importar notas.py`.
3. Clique em **Baixar** e confirme. Cada VM responde na mesma tela.

Uma VM anterior à 0.4.1 só aceita endereço da lista de permitidos dela: atualize a VM.

Se a VM já tem um script com esse nome, a pergunta avisa e o botão vira **Substituir**. Para trocar um script da lista, clique em **Substituir…** ao lado dele: o nome já vai preenchido.

A versão trocada fica na mesma pasta, com `.bak` no final (`importar notas.py.bak`). Se já existe um `.bak`, o antigo ganha a data no nome. Nenhum é apagado sozinho: apague quando não precisar mais (0.4.2).

Se a versão nova falhar, clique em **Desfazer** ao lado do script. Um script em execução não é trocado: espere terminar ou cancele a tarefa.

### Baixar o que um script gerou

1. Uma vez, na VM, crie uma pasta só para isso e informe:

   ```powershell
   shutup-and-run config set local_outputs "C:\robos\saida" --apply
   ```

2. Faça os scripts gravarem nela.
3. No monitor, em **Scripts**, abra **Arquivos gerados pelos scripts** e clique em **Baixar**.

Quem tem o token da VM lê todos os arquivos dessa pasta. Não aponte para uma pasta com outras coisas.

## Reiniciar a VM sem entrar nela

1. O logon automático precisa estar ligado na VM. O reinício já vem liberado na `1.4.0`; para desligar, abra **Permissões** no cartão do servidor. Servidor mais antigo: `shutup-and-run config set remote_restart true --apply`, uma vez, na VM.
2. No cartão do servidor, clique em **Reiniciar a máquina** e confirme. Se houver tarefa rodando, a VM é pausada e reinicia quando ela terminar.
3. Acompanhe em **Atualizações e reinícios**. A VM volta a receber tarefas sozinha.

O Windows fecha tudo o que estiver aberto, inclusive trabalho não salvo.

## Limpar o lixo do Windows

O Windows junta gigabytes em `AppData\Local\Temp`. O servidor limpa sozinho todo dia, à 1h e às 13h, mesmo com tarefas rodando. Para limpar na hora: em **Administração do servidor**, clique em **Limpar agora**. Além dos logs antigos, ele apaga os temporários do usuário sem mudança há 3 dias e o que o pip e o npm baixaram há mais de 30:

- o que estiver aberto em algum programa fica, e aparece como em uso;
- a limpeza segue em segundo plano, e o cartão mostra quanto foi liberado;
- Downloads, Documentos, Área de Trabalho, Lixeira, perfis do Chrome e do Edge e anexos do Outlook nunca são tocados;
- outro horário: `shutup-and-run config set cleanup_hours "02-03; 14-15" --apply`.

`C:\Windows\Temp` e as sobras do Windows Update pedem administrador: ligue o Sensor de Armazenamento do Windows.

## Limpar processos presos

Python travado, `chromedriver` sem dono, navegador aberto por um robô que já morreu. **O que roda pelo monitor não precisa disso:** quando o script termina, tudo o que ele abriu é encerrado. A limpeza é para o que ainda roda pelo Agendador do Windows.

1. No monitor, em **Scripts**, abra **Baixar um script para a pasta** e cole:

   ```text
   https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/windows/clean-leftovers.ps1
   ```

2. Clique em **Executar…** com o argumento `-DryRun`. O log mostra o que seria encerrado, e nada é.
3. Se a lista estiver certa, execute sem argumentos, ou com `-PythonHours 6` para incluir os Python que rodam há mais de 6 horas.
4. Dê um nome e clique em **Salvar comando**.

| Argumento | O que faz |
| --- | --- |
| nenhum | Encerra o `chromedriver`, o `geckodriver` e o `msedgedriver` cujo script já terminou, com o navegador deles, se abertos há mais de 10 minutos. |
| `-Minutes 30` | Muda esses 10 minutos. |
| `-PythonHours 6` | Encerra também todo Python aberto há mais de 6 horas. Se um programa seu em Python fica sempre aberto, não use. |
| `-DryRun` | Só mostra. |

Ele nunca encerra o serviço, um script que o serviço esteja rodando, o navegador que uma pessoa abriu nem a sessão de outro usuário. Não use se um robô seu deixa o navegador aberto de propósito depois de terminar.

### Se você usa um script seu

- **Pode:** encerrar `python.exe`, `cmd.exe`, `powershell.exe`, `chromedriver.exe`. O serviço continua, mas as tarefas que usam esses programas caem.
- **Nunca:** `conhost.exe`, `shutup-and-run.exe`, "todos os processos do usuário" ou encerrar a sessão. O serviço cai, e com ele o acesso pelo relay e a tela no painel.

Se o serviço caiu, não espere que ele volte sozinho. Entre pelo console do Proxmox e rode `schtasks /Run /TN shutup-and-run-server`, ou reinicie a VM.

## Se falhar

| O que aparece | Faça |
| --- | --- |
| `goes with SHUTUP_AND_RUN_PROFILE=server` | A máquina ainda não é um servidor: use a linha de **+ Novo servidor**. |
| `this PC runs the WSL worker` | Esse PC já é um worker de cliente. Um servidor Windows precisa ser outra máquina. |
| `DESKTOP_NOT_AVAILABLE` | O TightVNC está parado ou sumiu. Rode a linha da tela de novo. |
| `port 5900 is taken by ...` | Outro programa ocupa a porta da tela, e nada foi mudado. Encerre-o e rode a linha de novo. |
| `DESKTOP_NO_SESSION` | Não há ninguém logado. Entre pelo console do Proxmox e ligue o logon automático. |
| A tela parou depois de fechar o RDP | Feche e abra a tela de novo no painel. |
| `WINDOWS_NO_AUTOLOGON` | Depois de um reinício, a VM espera alguém entrar. Ligue o logon automático (o Autologon, da Microsoft, faz isso). |
| `WINDOWS_SLEEPS` | A VM suspende sozinha. Nela, rode `powercfg /change standby-timeout-ac 0`. |
| `WINDOWS_REBOOT_PENDING` | O Windows Update espera um reinício. Pause a VM no monitor, espere esvaziar e reinicie na hora que você escolher. |
| `RESTART_REFUSED` | O Windows não deixou o usuário reiniciar. Na VM, como administrador, em `secpol.msc`, inclua o usuário em **Desligar o sistema**. |
| A VM sumiu do monitor depois de uma limpeza | O script encerrou o serviço: [limpar processos presos](#limpar-processos-presos). |
| `OBSERVE_JOB_SILENT` | Um script parou de escrever há 15 minutos ou mais. Veja o log e a tela da VM; se travou, cancele a tarefa. |
| `PYTHON_NOT_FOUND` | Instale o Python, ou aponte: `shutup-and-run config set python C:\venv\Scripts\python.exe --apply`. |
| Sem botões de tela no painel | O painel está sem `MONITOR_SCREEN_URL`: [painel web](painel-web.md). |

## Quanto posso rodar, e quando é seguro abrir a tela

- Na página do servidor, abra **Métricas e configuração do servidor**. **No máximo, cada tarefa** é o limite de cada script; **Este serviço** e **TightVNC** são o que o próprio serviço ocupa.
- Ao lado de **Ver tela** está quanto a tela usou da última vez e a memória disponível agora. Se sobra bem mais do que ela usou, pode abrir.
- Com uma vaga, o script fica com a VM quase toda (menos 10% da memória, de 512 MB a 2 GB). Três navegadores no mesmo script cabem numa VM de 5 GB se já cabiam fora do serviço.
- Mudou a memória da VM ou as vagas? Reinicie o servidor: os limites são calculados quando ele começa.

Quem controla a tela controla a máquina inteira. Por isso só o administrador do painel a abre, nunca um link de cliente.

Detalhes: [SERVER.md, servidor Windows](../SERVER.md#a-windows-server-scripts-no-wsl-0251) e [a área de trabalho](../SERVER.md#its-desktop-on-the-web-panel-0312).
