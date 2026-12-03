# Runbook: testes no Windows Sandbox (para o agente de IA no Windows do dono)

Este documento é para um agente de IA rodando no Windows do dono do projeto, com acesso ao PowerShell. O objetivo é testar no Windows Sandbox o que o CI não consegue (o CI roda num runner do GitHub, sem desktop real, com usuário administrador e sem o relay de produção), e devolver um relatório que o dono cola na conversa com quem mantém o código.

O PC já tem o **monitor** instalado e em uso (`http://127.0.0.1:8789/`). **Não mexa nele** além do que a Parte B pede (adicionar e depois remover um servidor e um PC de teste). Tudo o que é instalado roda dentro do Sandbox, que some quando é fechado.

## Regras de segurança (valem para todo o runbook)

- **Nunca** escreva no relatório, num print ou num arquivo fora do Sandbox: um token, uma senha, uma linha de convite (`sars://...`), a linha de **+ Novo servidor** ou **+ Novo PC**, o arquivo compartilhado e a senha dele. Esses valores só são colados dentro do Sandbox.
- Os arquivos que a Parte A grava no host já trocam o token do servidor de teste por `***`. Mesmo assim, rode a verificação da Parte C antes de enviar qualquer coisa.
- Se uma mensagem de erro tiver um desses valores, troque-o por `<REMOVIDO>` antes de copiar.
- Não mude nada do relay de produção além de criar e depois remover os itens de teste da Parte B.

## Pré-requisitos

1. Windows 11 Pro, Enterprise ou Education, com o Sandbox ativado (PowerShell como administrador, depois reiniciar):
   ```powershell
   Enable-WindowsOptionalFeature -Online -FeatureName Containers-DisposableClientVM -All
   ```
2. `git` instalado, e o repositório atualizado na `main`:
   ```powershell
   git clone https://github.com/nailtongomes/shutup-and-run C:\src\shutup-and-run   # se ainda não existir
   cd C:\src\shutup-and-run; git checkout main; git pull
   ```
3. A versão publicada mais recente tem o que vai ser testado: `https://github.com/nailtongomes/shutup-and-run/releases/latest` deve ser **0.2.52** ou mais nova. O Sandbox baixa sempre a última versão publicada.
4. Só um Sandbox pode estar aberto por vez. Feche o anterior antes de cada etapa.

## Parte A: testes automáticos (sem segredos, sem o relay de produção)

Cada comando abre o Sandbox, roda sozinho, grava os resultados numa pasta do host e fecha. Não clique em nada dentro do Sandbox enquanto ele roda. Cada um leva de 5 a 15 minutos.

### A1. Instalação e tarefa de logon como usuário comum

```powershell
cd C:\src\shutup-and-run
.\tests\windows-sandbox\run.ps1 -ResultsDir C:\sar-sandbox-results-user
```

Testa o `install.ps1` duas vezes (instalação e atualização) e a tarefa de logon criada por um usuário que **não** é administrador. Os detalhes estão em [tests/windows-sandbox/README.md](../tests/windows-sandbox/README.md).

### A2. Servidor Windows, scripts, atualização e tela cheia

```powershell
.\tests\windows-sandbox\run.ps1 -Suite server -ResultsDir C:\sar-sandbox-results-server -TimeoutMinutes 30
```

Como o usuário logado no Sandbox ([tests/windows-sandbox/server.ps1](../tests/windows-sandbox/server.ps1)):

| Item | O que confere |
|---|---|
| `server-install`, `server-task`, `server-health` | `install.ps1` com `SHUTUP_AND_RUN_PROFILE=server`: a tarefa `shutup-and-run-server` no logon, sem elevação, e o `/health` respondendo com o token |
| `ps1-runs`, `ps1-sees-no-server-variable` | um `.ps1` baixado do GitHub roda com `env` e argumentos, devolve o código 3 e não vê nenhuma `SHUTUP_AND_RUN_*` |
| `cmd-runs` | um `.cmd` com argumentos |
| `ps1-runs-again-from-its-copy` | a segunda execução pergunta ao GitHub se mudou e usa a cópia local |
| `off-the-allowlist-403`, `a-container-image-400` | as recusas |
| `cancel-ends-the-child` | cancelar a tarefa encerra o processo filho que o script abriu (Job Object) |
| `cancel-closes-edge` | um script que abre o Edge visível: cancelar fecha todos os `msedge.exe` dele |
| `memory-limit-refuses` | `memory: 256m` num script que tenta alocar 2 GiB: a alocação é recusada |
| `doctor-is-the-servers` | o `doctor` roda no servidor (não no WSL) e não imprime o token |
| `server-update`, `update-interrupts-the-running-job` | a mesma linha sem variáveis atualiza, mantém o token, e a tarefa que rodava aparece como `interrupted` |
| `internet-connected` | o compartilhamento de internet conecta num relay local (127.0.0.1) |
| `full-screen-without-the-setting` (INFO) | **o que o Windows responde** com o Edge em tela cheia nesta sessão do Sandbox: o estado e o motivo da espera. É uma leitura, não um aprovado ou reprovado |
| `full-screen-with-lend-on-presenting` | com `--lend-on-presenting`, a mesma tela cheia não segura mais |

### O que guardar da Parte A

- O `summary.txt` de cada pasta (`C:\sar-sandbox-results-user`, `C:\sar-sandbox-results-server`), inteiro.
- Para cada `FAIL`: o nome do item, a linha inteira, e os arquivos `*.stdout.log` e `*.stderr.log` daquela etapa (por exemplo `install-server.*` para `server-install`).
- Da pasta do servidor: `doctor.json`, `job-hog.txt`, `internet-status-full-screen.json` (todos já sem o token).
- Se o Sandbox não fechar sozinho ou o `run.ps1` disser "no result after N minutes", um print da janela do Sandbox.

## Parte B: com o monitor do PC e o relay de produção (manual)

Esta parte precisa de cliques no monitor do host e de colar linhas dentro do Sandbox. Se você (agente) não consegue clicar na tela, peça ao dono para fazer os passos marcados com **[dono]** e siga com o resto.

Abra um Sandbox **com área de transferência** para colar as linhas. Crie `C:\sar-manual.wsb` com este conteúdo (crie antes a pasta `C:\sar-share`):

```xml
<Configuration>
  <Networking>Enable</Networking>
  <ClipboardRedirection>Enable</ClipboardRedirection>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>C:\sar-share</HostFolder>
      <SandboxFolder>C:\sar-share</SandboxFolder>
      <ReadOnly>false</ReadOnly>
    </MappedFolder>
  </MappedFolders>
</Configuration>
```

e abra com `Start-Process C:\sar-manual.wsb`. Dentro do Sandbox, use o PowerShell (o usuário do Sandbox é administrador).

### B1. Um servidor Windows alcançado pelo relay

1. **[dono]** No monitor do host, **+ Novo servidor** com o nome `sandbox-teste`. Ele mostra uma linha de instalação (Linux) com `SHUTUP_AND_RUN_REACH=...` e `SHUTUP_AND_RUN_API_TOKEN=...`. Copie **só os dois valores**.
2. No PowerShell do Sandbox, troque os dois valores e rode:
   ```powershell
   $env:SHUTUP_AND_RUN_PROFILE = "server"
   $env:SHUTUP_AND_RUN_ALLOWLIST = "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/tests/windows-sandbox/scripts/"
   $env:SHUTUP_AND_RUN_REACH = "COLE_O_VALOR_DE_REACH"
   $env:SHUTUP_AND_RUN_API_TOKEN = "COLE_O_VALOR_DE_API_TOKEN"
   irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
   ```
3. Anote: terminou com `health: ok`? Mostrou `url: https://.../s/sandbox-teste (through the relay)`? (A URL pode ir para o relatório; o token não.)
4. **[dono]** No monitor do host, o servidor `sandbox-teste` fica verde em até 30 s? Mostra vagas, memória e disco?
5. **[dono]** No monitor do host, um lote: template com `{"image": "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/tests/windows-sandbox/scripts/hello.ps1", "command": ["lote", "{i}"]}` e 3 cópias. As três terminam com código 3? O log de cada uma mostra `args=lote 1`, `lote 2`, `lote 3`?
6. **[dono]** Um envio de `tree.ps1` e **Cancelar** pelo monitor do host: a tarefa termina como cancelada em até 15 s?

### B2. Compartilhar o servidor com um "cliente"

1. **[dono]** No monitor do host, no cartão do `sandbox-teste`, **Compartilhar com o cliente**, com uma senha de teste. Salve o arquivo baixado em `C:\sar-share` do host.
2. No Sandbox: `shutup-and-run monitor on`, depois abra `http://127.0.0.1:8789/` no Edge do Sandbox.
3. **Restaurar snapshot** com o arquivo de `C:\sar-share`, digite a senha e **Abrir**. Anote: o que a prévia lista (deve ser `+ sandbox-teste` em Servidores, nada em Valores) e qual opção veio marcada (deve ser **Mesclar**).
4. Restaure. O servidor aparece verde no monitor do Sandbox?
5. Pelo monitor do Sandbox, envie um `hello.ps1`. Ele aparece também no monitor do host (em execução ou nas encerradas)?
6. Abra o arquivo em `C:\sar-share` num editor de texto (no host): confirme que não aparece o token, o endereço nem o nome do servidor em texto claro, só `snapshot`, `version`, `saved_at`, `share` e `sealed`.

### B3. Uma VM que empresta a internet

Feche o Sandbox e abra outro (`Start-Process C:\sar-manual.wsb`), limpo.

1. **[dono]** No monitor do host, **+ Novo PC** com o id `sandbox-pc`, tipo **VM Windows**. Copie a linha.
2. Cole e rode a linha no PowerShell do Sandbox (ele já é administrador). Anote a última linha que ela imprime.
3. **[dono]** No monitor do host, em **Relays de internet**, o `sandbox-pc` aparece conectado, sem "em espera", com a versão 0.2.52?
4. No Sandbox, abra um vídeo no Edge em tela cheia (F11) por 1 minuto. **[dono]** O `sandbox-pc` continua conectado, sem `USER_PRESENTING`?
5. No Sandbox: `shutup-and-run internet status --json`. Copie só os campos `state`, `waiting` e o código da espera, se houver (a senha não aparece nesse comando).

### B4. Limpeza (no host)

1. **[dono]** No monitor do host: remover o servidor `sandbox-teste` (**Remover**), **Esquecer** o `sandbox-pc` no relay, e apagar em **Valores** os valores criados para eles (`INTERNET_SANDBOX-PC` ou parecido).
2. Apague `C:\sar-share\*` e `C:\sar-manual.wsb`.
3. Feche o Sandbox.

## Parte C: o relatório

### Antes de enviar: procurar segredos

```powershell
$pastas = "C:\sar-sandbox-results-user", "C:\sar-sandbox-results-server"
Get-ChildItem $pastas -File -Recurse | Select-String -Pattern 'sars?://[^\s"]*@', 'token=', 'Bearer [A-Za-z0-9_\-]{8,}', '"token"\s*:\s*"[^*]' |
  Select-Object Path, LineNumber
```

Tem que sair vazio. Se aparecer algo, não envie aquele arquivo: diga só que ele tinha um valor sensível e qual etapa o gerou.

### Formato

Escreva `C:\sar-relatorio.md` neste formato, e o dono cola o conteúdo na conversa:

```markdown
# Relatório do Windows Sandbox

- Windows: (winver, por exemplo 11 Pro 24H2, build 26100.xxxx)
- Versão testada: (a linha "INFO  version" de A2)
- Data e hora:

## A1 (usuário comum)
(summary.txt inteiro)
Falhas: (para cada FAIL: o item, a linha e o trecho relevante dos logs)

## A2 (servidor)
(summary.txt inteiro)
Leitura da tela cheia: (a linha INFO full-screen-without-the-setting e o conteúdo de internet-status-full-screen.json)
Memória: (o "exit", "reason" e "oom_killed" de job-hog.txt, e a última linha "holding N MiB" do log)
Falhas: (como em A1)

## B1 a B3
Para cada passo numerado: OK, FALHOU ou NÃO FEITO (e por quê), o que apareceu na tela e mensagens de erro exatas, sem segredos.

## Observações
Qualquer coisa estranha: janelas que abriram sozinhas, demoras, textos confusos no monitor ou na página, sugestões.
```

## O que o Sandbox não testa (fica para uma VM de verdade)

- O worker com WSL2 e Docker: o Sandbox não tem virtualização aninhada.
- O boot e o logon automático: reiniciar o Sandbox o apaga. A tarefa "no boot como SYSTEM" é criada e roda, mas não se vê um reinício.
- Uma sessão de Área de Trabalho Remota desconectada.
- Scripts `.py`: o Sandbox não tem Python. Os `.ps1`, `.cmd` e o Edge cobrem o Job Object.

Esses itens estão em [WINDOWS-PENDING.md](WINDOWS-PENDING.md).
