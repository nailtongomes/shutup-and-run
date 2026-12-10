# Receita: a máquina de um cliente como servidor (VM) e como internet

Esta receita é para quando um cliente empresta uma máquina dele para rodar as tarefas dele, e também a conexão residencial dessa máquina. No fim você tem:

- **Uma VM Linux dentro da máquina do cliente**, que é um servidor (`resource_profile = "server"`) alcançado pelo seu relay (`reach`). Nada fica aberto na máquina dele. No monitor ela aparece como qualquer servidor seu: você envia tarefas, cria repetições e dá ao cliente um link do painel web com as permissões que escolher.
- **A conexão dessa máquina no seu relay** (compartilhamento de internet). Quando a VM não tem slot livre, ou está fora do ar, a mesma tarefa sobe em outro servidor seu com `HTTPS_PROXY` passando pela internet do cliente.

Serve para fazer à mão ou para entregar a um agente de IA com acesso SSH. As partes marcadas **(você, no monitor)** são do dono, porque só o monitor faz as linhas de instalação. As outras podem ser do agente.

## Antes de começar

- **Versões.** O relay e o monitor precisam ser da 0.3.1 ou mais nova. A linha de um novo servidor passou a levar um token só daquele servidor (`relay::server_token`). Um relay mais antigo recusa essa linha (`REACH_REFUSED`). Atualize primeiro o relay, depois o monitor.
- **A máquina é do cliente.** Quem administra a máquina consegue ler o que roda na VM: a imagem, os scripts, o `env` de cada tarefa e o token desse servidor. Proteja os scripts e os valores do seu jeito: código compilado, segredos de validade curta, a parte valiosa numa API sua. O token desse servidor só abre esse servidor. A linha dele não serve para tomar o lugar de outro servidor seu no relay.
- **O que o cliente aceita.** Ele cede a VM (CPU, memória e disco fixos) e a conexão. Ele pode desligar a VM ou pausar a internet quando quiser. Escreva isso no acordo com ele ([CONVENTIONS.md](CONVENTIONS.md)).
- **Arquitetura.** Num Mac com Apple Silicon a VM é arm64. As imagens das tarefas precisam ter versão `linux/arm64`. Uma imagem só amd64 falha ao ser preparada.

### Regras para o agente de IA

- **Linhas secretas.** As linhas do monitor (`SHUTUP_AND_RUN_REACH`, `SHUTUP_AND_RUN_API_TOKEN`, `sars://…`) são segredos. Use-as só no comando que as pede. Nunca as escreva num relatório, num arquivo fora da máquina do cliente, num commit ou numa mensagem. Se uma saída trouxer um desses valores, troque por `<REMOVIDO>` antes de copiar.
- **Limite do que mexer.** Não mexa em nada da máquina do cliente além do que esta receita pede: o Multipass, a VM `sar-server` e, no Windows ou Linux, o compartilhamento de internet.
- **Quando algo der errado.** Se um passo falhar, pare e devolva a mensagem de erro e a saída de `sudo shutup-and-run doctor` da VM. Não tente contornar.

## Parte 1: as duas linhas (você, no monitor)

Use nomes que digam de quem é a máquina. Aqui o cliente fictício é "Exemplo":

1. **A linha do servidor.** No cartão do relay, clique em **+ Novo servidor**:
   - nome: `cli-exemplo-vm`;
   - lista de imagens: as imagens das tarefas dele, por exemplo `ghcr.io/voce/robo`.

   O monitor já põe o servidor na lista, com a URL `https://RELAY:7000/s/cli-exemplo-vm`, e mostra a linha de instalação **uma vez**. Copie essa linha.
2. **A linha da internet.** No mesmo cartão, clique em **+ Novo PC**: id `cli-exemplo`, grupo `cli-exemplo`, e o tipo de máquina. O monitor guarda a senha como valor `INTERNET_CLI_EXEMPLO`, ou com o nome do grupo que você escolher, e mostra as linhas de instalação por sistema **uma vez**. Copie:
   - a linha do **Windows**, se a máquina for Windows;
   - a linha do **Linux** nos outros casos.
3. **Entrega ao agente.** Passe as duas linhas ao agente (ou guarde-as para a Parte 3), junto com:
   - o sistema da máquina do cliente;
   - quanto de CPU, memória e disco a VM pode ter;
   - a memória que cada tarefa usa.

## Parte 2: a VM (na máquina do cliente)

A VM é feita com o [Multipass](https://canonical.com/multipass). É o mesmo comando no Windows, no macOS e no Linux, e o resultado é um Ubuntu com rede NAT. A VM sai para a internet pelo IP da máquina, que é o IP residencial.

1. **Instale o Multipass**, como administrador:
   - **Windows 10/11 Pro**: `winget install Canonical.Multipass`. Ele usa o Hyper-V. No Windows Home, usa o VirtualBox, que o instalador oferece.
   - **macOS**: `brew install --cask multipass`.
   - **Linux**: `sudo snap install multipass`.
2. **Escolha o tamanho.** Deixe ao menos metade da máquina para o cliente. Slots = (memória da VM − 2 GiB) ÷ memória por tarefa, arredondado para baixo. Por exemplo, com 16 GiB e tarefas de 2 GiB, são 7 slots.
3. **Crie a VM:**
   ```bash
   multipass launch 24.04 --name sar-server --cpus 4 --memory 16G --disk 80G
   multipass list        # sar-server: Running
   ```
4. **Instale o servidor dentro dela.** Use a linha da Parte 1.1 como foi dada e acrescente o número de slots antes de `bash`:
   ```bash
   multipass exec sar-server -- bash -c "curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo SHUTUP_AND_RUN_PROFILE=server SHUTUP_AND_RUN_REACH='sars://cli-exemplo-vm:SEGREDO@relay.example.com:7000?token=TOKEN' SHUTUP_AND_RUN_API_TOKEN='TOKEN_DA_API' SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/voce/robo SHUTUP_AND_RUN_MAX_SLOTS=7 bash"
   ```
   (Os valores em maiúsculas são os da linha do monitor. Os daqui são ilustrativos.)

   O resumo no fim deve dizer `relay: connected`. Se disser `REACH_NOT_CONNECTED`, a VM não alcança o relay: ela continua tentando e você pode seguir. Se disser `REACH_REFUSED`, a linha está errada ou o relay é anterior à 0.3.1.
5. **Confira:**
   ```bash
   multipass exec sar-server -- sudo shutup-and-run doctor
   ```
   A linha `relay` deve estar ok. Um aviso `ROOM_FOR_MORE_SLOTS`, depois de alguns dias de uso, sugere mais slots. Mude com `sudo shutup-and-run config set max_slots N --apply`.
6. **A VM volta depois de reiniciar a máquina.** Reinicie a máquina do cliente uma vez e rode `multipass list`. Se `sar-server` não estiver `Running`, faça a VM iniciar com o sistema:
   - **Windows**, como administrador:
     ```powershell
     schtasks /Create /TN sar-server-vm /SC ONSTART /RU SYSTEM /TR "multipass start sar-server"
     ```
   - **Linux**: crie o arquivo `/etc/systemd/system/sar-server-vm.service` com o conteúdo abaixo e rode `sudo systemctl enable sar-server-vm`:
     ```ini
     [Unit]
     After=snap.multipass.multipassd.service
     [Service]
     Type=oneshot
     ExecStart=/snap/bin/multipass start sar-server
     [Install]
     WantedBy=multi-user.target
     ```
   - **macOS**: em Ajustes do Sistema > Energia, ligue "Iniciar automaticamente após falta de energia" e "Impedir repouso automático". Confira de novo após reiniciar.

## Parte 3: a internet (na máquina do cliente)

O compartilhamento de internet roda **fora** da VM sempre que der. Assim ele continua quando a VM está cheia, parada ou com problema.

- **Windows**: rode a linha do Windows da Parte 1.2 num PowerShell. Ela não instala o worker nem o WSL. Numa máquina sem ninguém logado, use a variante "ao ligar", que tem `SHUTUP_AND_RUN_AT_BOOT`, como administrador.
- **Linux**: rode a linha do Linux da Parte 1.2 (`curl … | sudo SHUTUP_AND_RUN_JOIN='sars://…' bash`). Ela não instala Docker.
- **macOS**: ainda não há binário para macOS. Use a linha do Linux **dentro da VM**:
  ```bash
  multipass exec sar-server -- sudo shutup-and-run internet on --join 'sars://cli-exemplo:SENHA@relay.example.com:7000?token=TOKEN' --wait 60
  ```
  Nesse caso a internet cai junto se a VM cair. Ela não para quando a VM fica sem slot, e também não para quando o servidor é pausado (veja abaixo).

Confira com `shutup-and-run internet status`, ou com `multipass exec sar-server -- sudo shutup-and-run internet status` no Mac: deve aparecer `connected`. No monitor, o PC `cli-exemplo` aparece conectado no cartão do relay, com o endereço dele.

## Parte 4: usar (você, no monitor)

- **Preparar a imagem.** No servidor `cli-exemplo-vm`, clique em **Preparar imagem** para a imagem das tarefas. O servidor usa `pull_policy` `never` e não baixa nada sozinho. Espere `ready`.
- **Tarefas e repetições.** Envie tarefas ou crie uma repetição (**+ Repetir**) nesse servidor, como em qualquer outro.
- **Link do cliente.** Em `/web`, escolha o servidor `cli-exemplo-vm`, escreva o nome do cliente e marque o que ele pode fazer:
  - ver as próximas execuções (marcado por padrão);
  - adiantar uma repetição;
  - ver a tela ou controlá-la;
  - cancelar.

  Clique em **Criar link** e depois em **Copiar com mensagem para o cliente**, e mande isso ao cliente. O link só mostra esse servidor, então o cliente só vê as tarefas dele.
- **Sem slot ou com a VM fora do ar.** Envie a mesma tarefa em outro servidor seu, pela internet do cliente:
  1. No formulário de envio do outro servidor, abra **Env para contêineres** no cartão do relay.
  2. Marque `cli-exemplo` e clique em **Pôr no envio**.

  O `env` recebe `HTTPS_PROXY`, `HTTP_PROXY`, `PROXY_STATUS_URL` e `EGRESS_PROXY_URL` com `{{kv.INTERNET_CLI_EXEMPLO}}` no lugar da senha. O monitor só põe o valor no momento do envio. Um orquestrador seu (n8n) faz o mesmo:
  1. Quando o servidor do cliente responde `429` `no_slots`, ou `503`, envie para outro servidor com esse `env`.
  2. O JSON vem de **Copiar como JSON**, com um segredo seu no lugar da senha.

  Essa tarefa não aparece no link do cliente, porque roda noutro servidor.
- **Pausa.** Pausar o servidor do cliente (**Pausar servidor**, `POST /v1/drain`) só impede novas tarefas nele. Desde a 0.3.1, a internet da máquina continua: a pausa de um servidor não para o compartilhamento de internet, só a pausa de um worker de PC.

## Atualizar e desfazer

- **Atualizar o servidor:** **Atualizar** no cartão do servidor no monitor (`POST /v1/upgrade`), com ele parado. Ou, na VM: `multipass exec sar-server -- sudo shutup-and-run upgrade`. No Mac isso atualiza também a internet, que roda no mesmo binário. No Windows, a linha da Parte 1.2 rodada de novo atualiza a internet.
- **Tirar o cliente:**
  1. No monitor, remova o servidor `cli-exemplo-vm` e revogue o link em `/web`.
  2. No cartão do relay, use **Suspender** no PC `cli-exemplo`, se quiser cortar já.
  3. Na máquina do cliente:
     - `multipass delete --purge sar-server`;
     - `shutup-and-run internet off`, com `sudo` no Linux;
     - no Linux, `curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo bash -s -- --uninstall`.

## O que o agente devolve

Um relatório curto, **sem nenhum segredo**, com:

1. o sistema e o hardware da máquina, e o tamanho dado à VM (CPU, memória, disco, slots);
2. a saída de `multipass list`;
3. a saída de `sudo shutup-and-run doctor` da VM, sem tokens (ela já não os imprime);
4. o estado da internet (`internet status`, sem a senha, que ele já não mostra);
5. se a VM voltou sozinha depois de reiniciar a máquina, e o que foi feito para isso;
6. qualquer passo que falhou, com a mensagem de erro.
