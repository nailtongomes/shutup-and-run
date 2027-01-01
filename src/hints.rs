//! The next step for every error and warning code, in the configured
//! language. A hint is short and names one concrete action, with the command
//! when there is one, for an agent with a shell and for a person being told
//! what to type. `docs/FOR-AGENTS.md` lists the same catalogue.

use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Pt,
}

static PORTUGUESE: AtomicBool = AtomicBool::new(false);

/// `language` of the config: `pt` is Portuguese, anything else English.
pub fn set_language(language: &str) {
    PORTUGUESE.store(language == "pt", Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if PORTUGUESE.load(Ordering::Relaxed) {
        Lang::Pt
    } else {
        Lang::En
    }
}

/// Reads `language` from the machine's config.json, when there is one.
pub fn load_language() {
    if let Some(language) = crate::config::json_path_for_cli()
        .ok()
        .and_then(|path| crate::config::read_json(&path).ok())
        .and_then(|map| {
            map.get("language")
                .and_then(Value::as_str)
                .map(String::from)
        })
    {
        set_language(&language);
    }
}

const GENERIC: (&str, &str) = (
    "Run `shutup-and-run doctor --report` and open the issue link it prints.",
    "Rode `shutup-and-run doctor --report` e abra o link de issue que ele imprime.",
);

/// Code, English, Portuguese.
pub const CATALOG: &[(&str, &str, &str)] = &[
    ("REPEAT_ENV_CONFLICT", "Reload the recurring task before editing again; another environment revision was saved.", "Recarregue a tarefa recorrente antes de editar novamente; outra revisão do ambiente foi salva."),
    ("HTTP_ERROR", "Check the response status and task state before retrying; keep request_id and CF-Ray for diagnosis.", "Confira o status da resposta e o estado da tarefa antes de tentar de novo; guarde request_id e CF-Ray para diagnóstico."),
    ("HTTP_INVALID_RESPONSE", "The intermediary did not return valid JSON. Check the task state before repeating a write.", "O intermediário não retornou JSON válido. Confira o estado da tarefa antes de repetir uma escrita."),
    ("HTTP_NETWORK_ERROR", "Check connectivity and the task state. A lost connection does not confirm the operation failed.", "Confira a conexão e o estado da tarefa. Uma conexão perdida não confirma que a operação falhou."),
    ("HTTP_TIMEOUT", "Check the task state before trying again. The operation may have completed after the connection timed out.", "Confira o estado da tarefa antes de tentar de novo. A operação pode ter terminado após o timeout da conexão."),

    // The command line itself.
    ("USAGE", "Wrong command line. Run `shutup-and-run --help` and copy the command from there.", "Linha de comando errada. Rode `shutup-and-run --help` e copie o comando de lá."),
    ("INVALID_VALUE", "Nothing was written. Run `shutup-and-run config keys`, then set the key again with a valid value.", "Nada foi gravado. Rode `shutup-and-run config keys` e defina a chave de novo com um valor válido."),
    ("FAILED", "Run `shutup-and-run doctor` and follow the hint of each failed line.", "Rode `shutup-and-run doctor` e siga a dica de cada linha que falhou."),
    ("NOT_INSTALLED", "Run `shutup-and-run wsl install` in an administrator terminal.", "Rode `shutup-and-run wsl install` em um terminal de administrador."),
    // Config.
    ("CONFIG_INVALID", "Run `shutup-and-run config validate` to see the bad value; fix it with `shutup-and-run config set KEY VALUE`, or `shutup-and-run config reset`.", "Rode `shutup-and-run config validate` para ver o valor errado; corrija com `shutup-and-run config set CHAVE VALOR`, ou `shutup-and-run config reset`."),
    ("CONFIG_FAILED", "Run `shutup-and-run config validate`; if the file cannot be repaired, `shutup-and-run config reset`.", "Rode `shutup-and-run config validate`; se o arquivo não tiver conserto, `shutup-and-run config reset`."),
    ("SCREEN_VIEW_NO_PAGE", "Turn the local page on with `shutup-and-run config set status_page true --apply`, or the screen view off with `shutup-and-run config set screen_view false --apply`.", "Ligue a página local com `shutup-and-run config set status_page true --apply`, ou desligue a tela com `shutup-and-run config set screen_view false --apply`."),
    ("CONFIG_FILES_BOTH", "Keep the file the service reads (`systemctl cat shutup-and-run` names it) and move the other out of /etc/shutup-and-run; to update, run the plain install line, which keeps the file the service reads.", "Mantenha o arquivo que o serviço lê (`systemctl cat shutup-and-run` mostra qual) e tire o outro de /etc/shutup-and-run; para atualizar, rode a linha de instalação sem perfil, que mantém o arquivo que o serviço lê."),
    ("CONFIG_FALLBACK_IN_USE", "The config file was damaged and a fallback runs. Run `shutup-and-run config reset`, then set the poll URL again.", "O arquivo de config estava danificado e uma cópia reserva está em uso. Rode `shutup-and-run config reset` e defina a poll URL de novo."),
    ("POLL_INTERVAL_RAISED", "Run `shutup-and-run config set poll_interval_secs 30 --apply`.", "Rode `shutup-and-run config set poll_interval_secs 30 --apply`."),
    ("POLL_INTERVAL_TOO_LOW", "Use 30 or more: `--poll-interval-secs 30`, or leave the option out.", "Use 30 ou mais: `--poll-interval-secs 30`, ou não passe a opção."),
    ("STORAGE_NOT_WRITABLE", "Run the command as root (Linux: `sudo`), or point `history_path` at a writable folder with `shutup-and-run config set history_path PATH`.", "Rode o comando como root (Linux: `sudo`), ou aponte `history_path` para uma pasta gravável com `shutup-and-run config set history_path CAMINHO`."),
    ("ALLOWLIST_WARNING", "Add the image: `shutup-and-run config set allowlist IMAGE --apply`, or let the poll URL choose with `shutup-and-run config set poll_any_image true --apply`.", "Adicione a imagem: `shutup-and-run config set allowlist IMAGEM --apply`, ou deixe a poll URL escolher com `shutup-and-run config set poll_any_image true --apply`."),
    ("ALLOWLIST_FAILED", "Run `shutup-and-run config set allowlist IMAGE --apply` with at least one image.", "Rode `shutup-and-run config set allowlist IMAGEM --apply` com pelo menos uma imagem."),
    // Docker and the service.
    ("DOCKER_UNAVAILABLE", "Start Docker. Windows: `shutup-and-run wsl stop` then `shutup-and-run wsl start`. Linux: `sudo systemctl start docker`.", "Inicie o Docker. Windows: `shutup-and-run wsl stop` e depois `shutup-and-run wsl start`. Linux: `sudo systemctl start docker`."),
    ("DOCKER_FAILED", "Windows: `shutup-and-run wsl stop` then `shutup-and-run wsl start`; still failing, `shutup-and-run wsl reset`.", "Windows: `shutup-and-run wsl stop` e depois `shutup-and-run wsl start`; se continuar, `shutup-and-run wsl reset`."),
    ("SERVICE_PORT_IN_USE", "Pick another port: `shutup-and-run config set listen 127.0.0.1:8788`, then start the service again.", "Escolha outra porta: `shutup-and-run config set listen 127.0.0.1:8788` e inicie o serviço de novo."),
    ("SERVICE_FAILED", "Follow the docker line first if it failed, then start the service: Windows `shutup-and-run wsl start`, Linux `sudo systemctl restart shutup-and-run`.", "Siga primeiro a linha do docker, se ela falhou, e inicie o serviço: Windows `shutup-and-run wsl start`, Linux `sudo systemctl restart shutup-and-run`."),
    ("SERVICE_NOT_RUNNING", "Start the service: Windows `shutup-and-run wsl start`, Linux `sudo systemctl restart shutup-and-run`.", "Inicie o serviço: Windows `shutup-and-run wsl start`, Linux `sudo systemctl restart shutup-and-run`."),
    ("WORKER_PAUSED", "Run `shutup-and-run resume`.", "Rode `shutup-and-run resume`."),
    ("LOCAL_ADDRESS_BANNED", "Run `shutup-and-run bans lift {}`, then check the token of whoever calls this machine.", "Rode `shutup-and-run bans lift {}` e confira o token de quem chama esta máquina."),
    ("ADDRESS_BANNED", "Only if one of the addresses is yours: `shutup-and-run bans lift IP`.", "Só se um dos endereços for seu: `shutup-and-run bans lift IP`."),
    ("RESOURCES_FAILED", "Free memory or disk on this machine, or lower the need: `shutup-and-run config set max_slots 1 --apply`.", "Libere memória ou disco nesta máquina, ou reduza a exigência: `shutup-and-run config set max_slots 1 --apply`."),
    ("RESOURCES_WARNING", "The worker waits until memory and disk are free again. Close heavy programs or free disk space.", "O worker espera até haver memória e disco livres. Feche programas pesados ou libere espaço em disco."),
    ("LOW_MEMORY", "It clears when programs close or a job ends. To ask for less: `shutup-and-run config set min_free_memory 1g --apply`. On Windows, `shutup-and-run wsl limits` shows what WSL2 has.", "Passa quando programas fecham ou uma tarefa termina. Para exigir menos: `shutup-and-run config set min_free_memory 1g --apply`. No Windows, `shutup-and-run wsl limits` mostra quanto o WSL2 tem."),
    ("JOBS_MEMORY_COMMITTED", "It clears when a job ends: the jobs running reserve all this machine lets its jobs use. To fit more at once, send jobs that ask for less `memory`, or see Capacity on the server's card in the web panel.", "Passa quando uma tarefa termina: as que estão rodando reservam tudo o que esta máquina deixa as tarefas usarem. Para caber mais ao mesmo tempo, peça menos `memory` nas tarefas, ou veja Capacidade no cartão do servidor, no painel web."),
    ("CONCURRENCY_KEY_BUSY", "Put the job back in your queue and send it when one job of that concurrency_key ends; the limit is `max_jobs_per_key`.", "Devolva a tarefa à sua fila e envie quando uma tarefa dessa concurrency_key terminar; o limite é `max_jobs_per_key`."),
    ("IMAGE_NOT_PRESENT", "Prepare the image first: `POST /v1/images/pull` with its name, wait for `state` `ready` on `GET /v1/images/pull?image=NAME`, then send the job again; or `shutup-and-run config set pull_policy missing --apply` to pull while a job waits.", "Prepare a imagem antes: `POST /v1/images/pull` com o nome dela, espere `state` `ready` em `GET /v1/images/pull?image=NOME` e envie a tarefa de novo; ou `shutup-and-run config set pull_policy missing --apply` para baixar enquanto a tarefa espera."),
    ("REPEATS_FULL", "Stop a repeat you no longer need (`DELETE /v1/repeats/ID`, or **Stop repeating** in the monitor) and push again; a server keeps at most one repeat with a wait per slot (`max_slots`), and 200 schedules (`cron`).", "Pare uma repetição de que não precisa mais (`DELETE /v1/repeats/ID`, ou **Parar repetição** no monitor) e envie de novo; um servidor guarda no máximo uma repetição com intervalo por slot (`max_slots`) e 200 agendamentos (`cron`)."),
    ("REPEAT_RUNNING", "Its run has not ended: wait for it (`GET /v1/repeats/ID`) or end that run with `DELETE /v1/jobs/JOB`, and the repeat starts again after its wait.", "A execução dela ainda não terminou: espere (`GET /v1/repeats/ID`) ou encerre essa execução com `DELETE /v1/jobs/JOB`, e a repetição volta depois da espera."),
    ("SCREEN_VIEW_OFF", "Turn it on at that machine: `shutup-and-run config set screen_view true --apply` (a server has it on unless it was set off).", "Ligue na própria máquina: `shutup-and-run config set screen_view true --apply` (num servidor ela já vem ligada, a menos que tenha sido desligada)."),
    ("PYTHON_NOT_FOUND", "A .py job runs with {}: install Python for the logged-on user, or set `python` to its full path (`config set python C:\\path\\python.exe`); scripts of .ps1, .cmd and .exe need none.", "Um job .py roda com {}: instale o Python para o usuário logado, ou aponte `python` para o caminho completo (`config set python C:\\caminho\\python.exe`); scripts .ps1, .cmd e .exe não precisam dele."),
    ("REACH_NOT_CONNECTED", "The worker dials the relay {} again by itself: check that this machine reaches it (`nc -vz HOST PORT` on Linux, `Test-NetConnection HOST -Port PORT` on Windows) and that the relay runs 0.2.50 or later.", "O worker disca de novo para o relay {} sozinho: confira se esta máquina o alcança (`nc -vz HOST PORTA` no Linux, `Test-NetConnection HOST -Port PORTA` no Windows) e se o relay roda a 0.2.50 ou mais nova."),
    ("REACH_REFUSED", "The relay says why on this line: a wrong servers' token or a line of another relay means a new line from the monitor (`shutup-and-run config set reach 'sars://...' --apply`); an id in use means another machine has it, so give this one a new id there.", "O relay diz o motivo nesta linha: token de servidores errado ou linha de outro relay pede uma linha nova do monitor (`shutup-and-run config set reach 'sars://...' --apply`); id em uso quer dizer que outra máquina está com ele, então dê um id novo a esta lá."),
    ("SCREEN_NOT_AVAILABLE", "Send the job with `USE_XVFB=1`, `USE_VNC=1` and `USE_NOVNC=1` in its env (noVNC on port 6080) and open its screen while it runs; a server before 0.2.49 has no screen route: update it.", "Envie a tarefa com `USE_XVFB=1`, `USE_VNC=1` e `USE_NOVNC=1` no env (noVNC na porta 6080) e abra a tela enquanto ela roda; um servidor anterior à 0.2.49 não tem a rota da tela: atualize-o."),
    ("LOCAL_SCRIPTS_OFF", "Name the folder at that Windows machine: `shutup-and-run config set local_scripts C:\\robos\\scripts --apply`.", "Informe a pasta na própria máquina Windows: `shutup-and-run config set local_scripts C:\\robos\\scripts --apply`."),
    ("LOCAL_SCRIPTS_MISSING", "Create the folder that `local_scripts` names, readable by the user who stays signed in, or name another: `shutup-and-run config set local_scripts C:\\robos\\scripts --apply`.", "Crie a pasta que está em `local_scripts`, com leitura para o usuário que fica logado, ou informe outra: `shutup-and-run config set local_scripts C:\\robos\\scripts --apply`."),
    ("WINDOWS_NO_AUTOLOGON", "Turn on automatic logon on that machine for the user who runs the scripts (Microsoft's Autologon does it), or sign in there after each restart: the server starts at logon.", "Ligue o logon automático nessa máquina para o usuário que roda os scripts (o Autologon, da Microsoft, faz isso), ou entre nela depois de cada reinício: o servidor começa no logon."),
    ("WINDOWS_SLEEPS", "On that machine run `powercfg /change standby-timeout-ac 0`, so it never sleeps while plugged in.", "Nessa máquina rode `powercfg /change standby-timeout-ac 0`, para ela nunca suspender ligada na tomada."),
    ("WINDOWS_REBOOT_PENDING", "Restart that machine at a time you choose: pause its new jobs, wait until it is empty, restart it, and resume.", "Reinicie essa máquina na hora que você escolher: pause as novas tarefas, espere esvaziar, reinicie e retome."),
    ("LOCAL_OUTPUTS_OFF", "To take the files its scripts leave, name one folder at that Windows machine: `shutup-and-run config set local_outputs C:\\robos\\output --apply`; every file in it can then be downloaded with the server's token.", "Para baixar os arquivos que os scripts geram, defina uma pasta na própria máquina Windows: `shutup-and-run config set local_outputs C:\\robos\\saida --apply`; todo arquivo dela passa a poder ser baixado com o token do servidor."),
    ("LOCAL_OUTPUTS_MISSING", "Create the folder that `local_outputs` names on that machine, readable by the user who stays signed in.", "Crie nessa máquina a pasta que `local_outputs` indica, com leitura para o usuário que fica logado."),
    ("OUTPUT_NOT_FOUND", "Open the list again: the file was moved, renamed or deleted on the machine.", "Abra a lista de novo: o arquivo foi movido, renomeado ou apagado na máquina."),
    ("OUTPUT_NOT_READ", "Close the program that has the file open on that machine, or wait for the script to finish it, and try again.", "Feche o programa que está com o arquivo aberto nessa máquina, ou espere o script terminar de gravar, e tente de novo."),
    ("OUTPUT_TOO_LARGE", "Have the script split or compress the file: the most given at once is 100 MiB.", "Faça o script dividir ou compactar o arquivo: o máximo por vez é 100 MiB."),
    ("FILES_OFF", "Turn it on in that server's card on the panel, Robots' files (server 1.3.0 or later); its robots then get a folder of their own, with `files` in the request.", "Ligue no card desse servidor no painel, em Arquivos dos robôs (servidor 1.3.0 ou mais novo); os robôs passam a ter uma pasta própria, com `files` no pedido."),
    ("FILES_IN_USE", "Wait for that robot's job to end, or cancel it: its folder has one job at a time, and is changed only while none runs.", "Espere a tarefa desse robô terminar, ou cancele: a pasta é de uma tarefa por vez, e só muda com o robô parado."),
    ("FILES_FULL", "Delete what is no longer needed in Robots' files, on the server's card, or give them more there, under Limit and cleanup.", "Apague o que não serve mais em Arquivos dos robôs, no card do servidor, ou dê mais espaço ali mesmo, em Limite e limpeza."),
    ("FILES_NOT_FOUND", "Open the list again: the file was moved, renamed or deleted, or is a link, which is never followed.", "Abra a lista de novo: o arquivo foi movido, renomeado ou apagado, ou é um atalho, que nunca é seguido."),
    ("FILES_BAD_NAME", "Name the robot as in COMPUTERNAME and the file by its path below the folder, with no `..`.", "Informe o robô como em COMPUTERNAME e o arquivo pelo caminho dentro da pasta, sem `..`."),
    ("FILES_TOO_LARGE", "Send a file of at most 100 MiB, or have the robot download a larger one itself.", "Envie um arquivo de até 100 MiB, ou faça o próprio robô baixar um maior."),
    ("FILES_THERE", "Rename or delete the one that is there now, which is kept for 7 days too, and bring this one back again.", "Renomeie ou exclua o que está lá agora, que também fica guardado por 7 dias, e traga este de volta outra vez."),
    ("FILES_NOT_ZIPPED", "Download a folder inside it, or file by file: one zip has at most 4 GB and needs that much free disk on the server.", "Baixe uma pasta de dentro dela, ou arquivo por arquivo: um zip tem no máximo 4 GB e precisa desse espaço livre no disco do servidor."),
    ("FILES_NOT_DONE", "Try again: something changed the folder meanwhile, or has the file open on that machine; nothing was left half done.", "Tente de novo: algo mexeu na pasta nesse meio tempo, ou está com o arquivo aberto nessa máquina; nada ficou pela metade."),
    ("FILES_SETTING_INVALID", "Give them from 512 MB to what that disk has free, or 1% to 90% of it, and 0 to 3650 days.", "Dê de 512 MB até o que o disco tem livre, ou de 1% a 90% dele, e de 0 a 3650 dias."),
    ("AGENT_ARGUMENTS", "Read that tool's fields and their limits, correct the call and send it once more.", "Leia os campos dessa ferramenta e os limites deles, corrija a chamada e envie mais uma vez."),
    ("AGENT_NOT_FOUND", "List again, with the tool that gave that name or id, and use the one it gives now.", "Liste de novo, com a ferramenta que deu esse nome ou id, e use o que ela der agora."),
    ("AGENT_SERVER_AWAY", "Look at that server with fleet_status in a minute before you ask again: what was asked may have been done.", "Veja esse servidor com fleet_status em um minuto antes de pedir de novo: o que foi pedido pode ter sido feito."),
    ("AGENT_NOT_NOW", "Read why, and ask again only when that has changed.", "Leia o motivo e só peça de novo quando isso mudar."),
    ("AGENT_LIMIT", "Wait for the hour to pass, or tell the person, who can do it on the monitor.", "Espere passar a hora, ou avise a pessoa, que pode fazer isso no monitor."),
    ("AGENT_NEEDS_PERSON", "Tell the person what is missing and where, and do not try another way.", "Diga à pessoa o que falta e onde, e não tente outro caminho."),
    ("AGENT_NOT_DONE", "Read why and look at the state before you ask again; if it goes on, tell the person.", "Leia o motivo e veja o estado antes de pedir de novo; se continuar, avise a pessoa."),
    ("PERMISSION_INVALID", "Give an image's name as in `docker pull`, one repository each and no `*`; on a Windows server, a script's `https://` address or a folder of them ending in `/`.", "Dê o nome da imagem como no `docker pull`, um repositório por linha e sem `*`; num servidor Windows, o endereço `https://` de um script ou uma pasta terminada em `/`."),
    ("PERMISSION_IN_USE", "Stop or move those repeats, or remove those micro apps, first; or take the image off anyway: it is refused from the next start on.", "Pare ou mova essas repetições, ou remova esses micro apps, antes; ou tire a imagem mesmo assim: ela é recusada a partir do próximo início."),
    ("PERMISSION_NOT_DONE", "Update that server and try again; if it goes on, see its disk and `shutup-and-run doctor` there.", "Atualize esse servidor e tente de novo; se continuar, veja o disco dele e `shutup-and-run doctor` lá."),
    ("DESKTOP_NOT_PREPARED", "Once, on that Windows machine, run its install line with `$env:SHUTUP_AND_RUN_DESKTOP = \"1\"`: it installs TightVNC, which asks for an administrator; after that the panel turns it on and off.", "Uma única vez, nessa máquina Windows, rode a linha de instalação com `$env:SHUTUP_AND_RUN_DESKTOP = \"1\"`: ela instala o TightVNC, que pede um administrador; depois o painel liga e desliga."),
    ("FILES_FOLDER_UNUSABLE", "At that machine, let the service write in the folder of `robot_files_dir`, or name another: `shutup-and-run config set robot_files_dir /srv/shur-storage --apply`.", "Nessa máquina, deixe o serviço gravar na pasta de `robot_files_dir`, ou informe outra: `shutup-and-run config set robot_files_dir /srv/shur-storage --apply`."),
    ("APPS_NOT_HERE", "Choose a Linux server: micro apps are containers, and a Windows server has none.", "Escolha um servidor Linux: micro apps são contêineres, e um servidor Windows não tem."),
    ("APP_INVALID", "Correct the field named in the answer: a name has lower case letters, digits and `-`, and sizes are as `512m`.", "Corrija o campo que a resposta diz: o nome tem letras minúsculas, números e `-`, e tamanhos são como `512m`."),
    ("APP_NOT_FOUND", "List the micro apps of that server: this one was removed, or is on another.", "Veja a lista de micro apps desse servidor: este foi removido, ou está em outro."),
    ("APP_EXISTS", "Use another name, or change the version of the app that has this one.", "Use outro nome, ou troque a versão do app que já tem esse."),
    ("APP_BUSY", "Wait for the change going on to end, or stop it with Stop.", "Espere a mudança em andamento terminar, ou interrompa em Parar."),
    ("APP_NO_SLOT", "Stop an app you do not need, or give the server more slots under Capacity; one always stays for the robots.", "Pare um app que não usa, ou dê mais vagas ao servidor em Capacidade; uma sempre fica para os robôs."),
    ("APP_NO_MEMORY", "Give the app less memory, or stop another app on that server.", "Dê menos memória ao app, ou pare outro app desse servidor."),
    ("APP_IMAGE_NOT_ALLOWED", "Allow the image under Permissions, or with Allow and continue where you create the app.", "Libere a imagem em Permissões, ou em Liberar e continuar na criação do app."),
    ("APP_PULL_FAILED", "Check the image's name and tag, and that it is public or that `docker login` was done on that server.", "Confira o nome e a versão da imagem, e se ela é pública ou se `docker login` foi feito nesse servidor."),
    ("APP_START_FAILED", "Read the end of its log below the app: it ends by itself, or asks for a variable or more memory.", "Leia o fim do log do app: ele termina sozinho, ou pede uma variável ou mais memória."),
    ("APP_NO_ANSWER", "Set the port the app listens on, and have it listen on 0.0.0.0 and not only on 127.0.0.1.", "Informe a porta em que o app escuta, e faça ele escutar em 0.0.0.0, não só em 127.0.0.1."),
    ("APP_CHANGE_STOPPED", "Start it again when you want: it was stopped on request before it was ready.", "Inicie de novo quando quiser: ele foi interrompido a pedido antes de ficar pronto."),
    ("APP_DATA_FULL", "Raise the app's data limit and start it, or download its data and remove what is not needed.", "Aumente o limite de dados do app e inicie, ou baixe os dados e apague o que não serve."),
    ("APP_DISK_FULL", "It wrote too much outside /data: make it write there, or raise its disk limit in Change, and start it.", "Ele gravou demais fora de /data: faça o programa gravar lá, ou aumente o limite de disco em Mudar, e inicie."),
    ("APP_DATA_NOT_READ", "Try again in a minute; a folder over 4 GB is copied at that machine, from `apps/NAME` in the storage folder.", "Tente de novo em um minuto; uma pasta acima de 4 GB se copia na máquina, em `apps/NOME` na pasta de arquivos."),
    ("APP_NOT_RUNNING", "Start the app, or read its log: it does not answer now.", "Inicie o app, ou leia o log: ele não responde agora."),
    ("APP_UPLOAD_TOO_LARGE", "Send a smaller file, or raise the app's upload limit.", "Envie um arquivo menor, ou aumente o limite de envio do app."),
    ("APP_CODE_NOT_FOUND", "Publish again: the panel sends the code once more.", "Publique de novo: o painel envia o código outra vez."),
    ("APP_NO_BEFORE", "Publish the version you want: this app has none before this one, since only a version that ran and was replaced is kept.", "Publique a versão que você quer: este app não tem uma anterior, porque só fica guardada a versão que rodou e foi substituída."),
    ("APP_NOT_DONE", "Try again; if it goes on, see Docker and the disk of that server with `shutup-and-run doctor`.", "Tente de novo; se continuar, veja o Docker e o disco desse servidor com `shutup-and-run doctor`."),
    ("RESTART_OFF", "Turn it on in the web panel, Permissions on that server's card, or at that Windows machine: `shutup-and-run config set remote_restart true --apply`.", "Ligue no painel web, em Permissões no card desse servidor, ou na própria máquina Windows: `shutup-and-run config set remote_restart true --apply`."),
    ("RESTART_REFUSED", "Windows did not let this user restart the machine: as an administrator there, in secpol.msc, User Rights Assignment, add the user to Shut down the system.", "O Windows não deixou este usuário reiniciar a máquina: nela, como administrador, em secpol.msc, Atribuição de direitos de usuário, inclua o usuário em Desligar o sistema."),
    ("SCRIPT_NOT_ALLOWED", "Update that server: before 0.4.1 it downloads only from an address on its own allowlist.", "Atualize esse servidor: antes da 0.4.1 ele só baixa de um endereço da própria lista de permitidos."),
    ("SCRIPT_IN_USE", "Wait for the job that runs this script to end, or cancel it, then ask again; nothing was changed.", "Espere a tarefa que roda este script terminar, ou cancele, e peça de novo; nada foi alterado."),
    ("SCRIPT_FETCH_FAILED", "Open the address in a browser on that machine: it must answer the script itself, with no sign-in; nothing was changed.", "Abra o endereço num navegador daquela máquina: ele precisa entregar o próprio script, sem login; nada foi alterado."),
    ("SCRIPT_NOT_WRITTEN", "At that machine, check that the folder of the script exists, is no link, and that the user signed in can write to it.", "Naquela máquina, confira se a pasta do script existe, não é um atalho e aceita gravação do usuário logado."),
    ("SCRIPT_NO_PREVIOUS", "There is nothing to undo: only a script that a download replaced keeps the version before it.", "Não há o que desfazer: só o script que um download substituiu guarda a versão anterior."),
    ("DESKTOP_VIEW_OFF", "Turn it on in the web panel, Permissions on that server's card; where TightVNC was never installed, run the install line at that Windows machine once with `$env:SHUTUP_AND_RUN_DESKTOP = \"1\"`.", "Ligue no painel web, em Permissões no card desse servidor; onde o TightVNC nunca foi instalado, rode a linha de instalação uma vez nessa máquina Windows com `$env:SHUTUP_AND_RUN_DESKTOP = \"1\"`."),
    ("DESKTOP_NOT_AVAILABLE", "On that Windows machine, start the TightVNC Server service (`Start-Service tvnserver`, as an administrator) and see that it accepts loopback connections on port 5900; a server before 0.3.12 has no desktop route: update it.", "Nessa máquina Windows, inicie o serviço TightVNC Server (`Start-Service tvnserver`, como administrador) e veja se ele aceita conexões de loopback na porta 5900; um servidor anterior à 0.3.12 não tem a rota: atualize-o."),
    ("DESKTOP_NO_SESSION", "No session to show: sign in on the hypervisor's screen (automatic logon does it after a restart), or, for a session of Remote Desktop, tick Connect to RDP session in TightVNC Server's configuration.", "Nenhuma sessão para mostrar: entre pela tela do hypervisor (o logon automático faz isso depois de reiniciar) ou, para uma sessão de Área de Trabalho Remota, marque Connect to RDP session na configuração do TightVNC Server."),
    ("DESKTOP_PASSWORD_REFUSED", "On that Windows machine, give the VNC server's password with `shutup-and-run config set desktop_password PASSWORD`, then run the install line again to restart the server.", "Nessa máquina Windows, informe a senha do servidor VNC com `shutup-and-run config set desktop_password SENHA` e rode a linha de instalação de novo para reiniciar o servidor."),
    ("UPGRADE_UNAVAILABLE", "This machine cannot update itself when asked (not a server that `install.sh` made a systemd service of, run as root, or that `install.ps1` made a logon task of): update it at the machine, `sudo shutup-and-run upgrade` on Linux, the install line on Windows.", "Esta máquina não se atualiza a pedido (não é um servidor que o `install.sh` instalou como serviço do systemd, rodando como root, nem um que o `install.ps1` instalou como tarefa de logon): atualize na máquina, `sudo shutup-and-run upgrade` no Linux, a linha de instalação no Windows."),
    ("UPGRADE_UNKNOWN", "The server could not ask github.com for the newest release: check that it reaches github.com, then ask again.", "O servidor não conseguiu perguntar ao github.com qual é a versão mais nova: confira se ele alcança o github.com e peça de novo."),
    ("UPGRADE_RUNNING", "An update asked earlier is still running: wait about a minute for `GET /health` to answer on the new release.", "Uma atualização pedida antes ainda está rodando: espere cerca de um minuto até `GET /health` responder na versão nova."),
    ("JOBS_RUNNING", "Jobs are running or an image is being prepared: ask for the update again once `GET /health` says `slots_used` 0.", "Há tarefas rodando ou uma imagem sendo preparada: peça a atualização de novo quando `GET /health` disser `slots_used` 0."),
    ("CGROUP_V1", "Docker limits each job, but on cgroup v1; for the server profile boot with cgroup v2 (`systemd.unified_cgroup_hierarchy=1`) or use Ubuntu 22.04 or newer.", "O Docker limita cada tarefa, mas em cgroup v1; no perfil server, inicie com cgroup v2 (`systemd.unified_cgroup_hierarchy=1`) ou use Ubuntu 22.04 ou mais novo."),
    ("DISK_NEAR_MINIMUM", "Free disk space before jobs are refused: `POST /v1/maintenance/cleanup`, or see what fills it with `docker system df` and `du -xh --max-depth=2 / | sort -h | tail`.", "Libere espaço em disco antes que as tarefas sejam recusadas: `POST /v1/maintenance/cleanup`, ou veja o que ocupa com `docker system df` e `du -xh --max-depth=2 / | sort -h | tail`."),
    ("CONTAINER_LOG_UNLIMITED", "Give it a limit in its Compose file, `logging: {driver: json-file, options: {max-size: \"50m\", max-file: \"3\"}}`, and run `docker compose up -d`, which recreates it.", "Dê um limite no Compose dele, `logging: {driver: json-file, options: {max-size: \"50m\", max-file: \"3\"}}`, e rode `docker compose up -d`, que recria o container."),
    ("CLEANUP_OVERDUE", "The cleanup runs by itself every 12 hours and has not ended well for days: run it with `POST /v1/maintenance/cleanup` and look at its errors in `journalctl -u shutup-and-run`.", "A limpeza roda sozinha a cada 12 horas e não termina bem há dias: rode com `POST /v1/maintenance/cleanup` e veja os erros em `journalctl -u shutup-and-run`."),
    ("LOW_DISK", "Free disk space: `docker image prune -af` (Windows: `wsl -d shutup-and-run -u root docker image prune -af`). To ask for less: `shutup-and-run config set min_free_disk 2g --apply`.", "Libere espaço em disco: `docker image prune -af` (Windows: `wsl -d shutup-and-run -u root docker image prune -af`). Para exigir menos: `shutup-and-run config set min_free_disk 2g --apply`."),
    // Safety of the computer's owner. Nothing here is fixed by a config key.
    ("AUTHORIZATION_REQUIRED", "When the owner agreed in the contract, record it: `shutup-and-run safety authorize --owner-consent`; otherwise ask the person at this computer to open http://127.0.0.1:8787/ and authorize, or to run `shutup-and-run safety authorize`.", "Se o dono concordou no contrato, registre: `shutup-and-run safety authorize --owner-consent`; senão, peça à pessoa neste computador para abrir http://127.0.0.1:8787/ e autorizar, ou rodar `shutup-and-run safety authorize`."),
    ("SAFETY_BLOCKED", "It clears by itself when the computer recovers; no authorization lifts it. `shutup-and-run safety` shows which reading is critical.", "Passa sozinho quando o computador se recupera; nenhuma autorização libera. `shutup-and-run safety` mostra qual leitura está crítica."),
    ("SAFETY_TELEMETRY_MISSING", "The worker could not read memory, disk or load, so it starts nothing. Run `shutup-and-run doctor --report` and open the issue link.", "O worker não conseguiu ler memória, disco ou carga, então não inicia nada. Rode `shutup-and-run doctor --report` e abra o link de issue."),
    ("SAFETY_MEMORY_CRITICAL", "Close programs to free memory; jobs start again by themselves once it is back above the recovery line. On Windows, `shutup-and-run wsl limits` shows what WSL2 has.", "Feche programas para liberar memória; as tarefas voltam sozinhas quando ela passar da linha de recuperação. No Windows, `shutup-and-run wsl limits` mostra o que o WSL2 tem."),
    ("SAFETY_DISK_CRITICAL", "Free disk space until at least 3 GiB are free: `docker image prune -af` (Windows: `wsl -d shutup-and-run -u root docker image prune -af`), or delete files on the PC.", "Libere espaço em disco até sobrar pelo menos 3 GiB: `docker image prune -af` (Windows: `wsl -d shutup-and-run -u root docker image prune -af`), ou apague arquivos no PC."),
    ("SAFETY_CPU_CRITICAL", "The processor is saturated by other programs. Wait or close them; jobs start again by themselves when the load drops.", "O processador está saturado por outros programas. Aguarde ou feche-os; as tarefas voltam sozinhas quando a carga cair."),
    ("SAFETY_OOM_BREAKER", "Jobs ran out of memory three times in 30 minutes, so new ones pause for 15. Give the task more memory or a smaller workload at the service that sends it; see `shutup-and-run jobs`.", "Tarefas estouraram a memória três vezes em 30 minutos, então as novas pausam por 15. Dê mais memória à tarefa ou reduza a carga no serviço que a envia; veja `shutup-and-run jobs`."),
    ("SAFETY_SMALL_MACHINE", "This computer has under 7 GiB of memory (a PC sold with 8 GB is not small) or at most 2 processors, so its owner has to authorize jobs: see the hint of `AUTHORIZATION_REQUIRED`.", "Este computador tem menos de 7 GiB de memória (um PC vendido com 8 GB não é pequeno) ou no máximo 2 processadores, então o dono precisa autorizar as tarefas: veja a dica de `AUTHORIZATION_REQUIRED`."),
    ("SAFETY_MEMORY_LOW", "Less than 20% of the memory is available. Close programs, or the owner authorizes jobs under this condition: see the hint of `AUTHORIZATION_REQUIRED`.", "Menos de 20% da memória está disponível. Feche programas, ou o dono autoriza tarefas nessa condição: veja a dica de `AUTHORIZATION_REQUIRED`."),
    ("SAFETY_CPU_BUSY", "The processor is busy with other programs. It clears by itself, or the owner authorizes jobs under this condition: see the hint of `AUTHORIZATION_REQUIRED`.", "O processador está ocupado com outros programas. Passa sozinho, ou o dono autoriza tarefas nessa condição: veja a dica de `AUTHORIZATION_REQUIRED`."),
    ("SAFETY_HOST_UNKNOWN", "Windows is not telling the worker about the PC. Run `shutup-and-run wsl stop` then `shutup-and-run wsl start`; if it stays, update with the install line.", "O Windows não está informando o worker sobre o PC. Rode `shutup-and-run wsl stop` e depois `shutup-and-run wsl start`; se continuar, atualize com a linha de instalação."),
    ("USER_ACTIVE", "The PC is in use and `min_idle_secs` makes jobs wait; it clears by itself. To start jobs at any time: `shutup-and-run config set min_idle_secs 0 --apply`.", "O PC está em uso e `min_idle_secs` faz as tarefas esperarem; passa sozinho. Para começar tarefas a qualquer hora: `shutup-and-run config set min_idle_secs 0 --apply`."),
    ("OUTSIDE_LEND_HOURS", "It is outside `lend_hours`; jobs start again when the next window opens. To change it: `shutup-and-run config set lend_hours \"mon-fri 19-07; sat,sun\" --apply`, or `config unset lend_hours --apply` to lend at any time.", "Está fora de `lend_hours`; as tarefas voltam quando a próxima janela abrir. Para mudar: `shutup-and-run config set lend_hours \"mon-fri 19-07; sat,sun\" --apply`, ou `config unset lend_hours --apply` para emprestar a qualquer hora."),
    ("BATTERY_LOW", "The PC is on its battery below 60%; plug it in and jobs start again by themselves. Nothing changes this limit.", "O PC está na bateria abaixo de 60%; ligue na tomada e as tarefas voltam sozinhas. Nada muda esse limite."),
    ("ON_BATTERY", "Jobs still start; on the battery below 60% they wait. Plug the PC in to keep it from draining.", "As tarefas ainda começam; na bateria abaixo de 60% elas esperam. Ligue o PC na tomada para não descarregar."),
    ("USER_PRESENTING", "Someone is presenting or a program is in full screen; it resumes by itself when that ends. On a machine no one sits at (a VM): `shutup-and-run config set lend_on_presenting true --apply`, or `internet on --lend-on-presenting`.", "Alguém apresenta ou um programa está em tela cheia; volta sozinho quando isso acabar. Numa máquina sem ninguém à frente (uma VM): `shutup-and-run config set lend_on_presenting true --apply`, ou `internet on --lend-on-presenting`."),
    ("METERED_NETWORK", "The PC is on a metered network (a phone's hotspot or a mobile plan); jobs start again by themselves on another network. If the PC's owner agrees to spend that data: `shutup-and-run config set lend_on_metered true --apply`.", "O PC está numa rede limitada (o roteador do celular ou um plano móvel); as tarefas voltam sozinhas em outra rede. Se o dono do PC aceitar gastar esses dados: `shutup-and-run config set lend_on_metered true --apply`."),
    ("WORKER_BUSY", "Every slot is in use. Wait for the running job (`shutup-and-run jobs`) and try again.", "Todos os slots estão em uso. Aguarde a tarefa em execução (`shutup-and-run jobs`) e tente de novo."),
    ("ROOM_FOR_MORE_SLOTS", "If the jobs to come are like these, set the max_job_memory and max_slots the line names with `shutup-and-run config set KEY VALUE`, then `shutup-and-run config apply`.", "Se as próximas tarefas forem como estas, ajuste max_job_memory e max_slots com os valores da linha usando `shutup-and-run config set CHAVE VALOR`, depois `shutup-and-run config apply`."),
    ("MEMORY_TO_FREE", "Ask the person at the PC to close what they do not need now (the local page lists what holds the most), or wait: jobs start again by themselves.", "Peça a quem usa o PC para fechar o que não precisa agora (a página local lista o que mais ocupa), ou espere: as tarefas voltam sozinhas."),
    ("MEMORY_HELD_BY_PROGRAMS", "Tell the person at the PC which of these they could close, in their words; never close one for them.", "Diga a quem usa o PC quais destes dá para fechar, com as palavras dela; nunca feche um por ela."),
    ("MEMORY_SHORT_HOURS", "To lend only when memory is free, if the owner agrees: `shutup-and-run config set lend_hours \"{}\" --apply`.", "Para emprestar só quando há memória livre, se o dono concordar: `shutup-and-run config set lend_hours \"{}\" --apply`."),
    ("CLOCK_SKEW", "The service sets the WSL2 clock from Windows' by itself every 10 s and could not: restart it with `shutup-and-run wsl stop` and `shutup-and-run wsl start`, and send the supervisor log if it stays.", "O serviço acerta sozinho o relógio do WSL2 pelo do Windows a cada 10 s e não conseguiu: reinicie com `shutup-and-run wsl stop` e `shutup-and-run wsl start`, e mande o log do supervisor se continuar."),
    ("WSL_DISK_TO_COMPACT", "With no job running and the PC's owner agreeing, follow \"Give the WSL2 disk's space back\" in docs/WINDOWS.md: WSL is stopped and an administrator compacts the disk file with diskpart.", "Sem tarefa rodando e com o dono do PC de acordo, siga \"Give the WSL2 disk's space back\" no docs/WINDOWS.md: o WSL é parado e um administrador compacta o arquivo do disco com o diskpart."),
    ("WSL_MEMORY_NOT_RECLAIMED", "Run `shutup-and-run wsl limits --apply`: it adds autoMemoryReclaim=dropcache, keeps every other line and a .wslconfig.bak, and takes effect when WSL restarts.", "Rode `shutup-and-run wsl limits --apply`: ele acrescenta autoMemoryReclaim=dropcache, mantém as outras linhas e um .wslconfig.bak, e vale quando o WSL reiniciar."),
    ("SLOTS_EXCEED_MEMORY", "Run `shutup-and-run config set max_slots {} --apply`, or lower `max_job_memory`.", "Rode `shutup-and-run config set max_slots {} --apply`, ou reduza `max_job_memory`."),
    // The poll URL.
    ("POLL_URL_UNSET", "Run `shutup-and-run config set poll_url URL --apply` with the URL the service gave you.", "Rode `shutup-and-run config set poll_url URL --apply` com a URL que o serviço informou."),
    ("POLL_UNREACHABLE", "Check the internet and the address: `shutup-and-run config get poll_url --reveal`. On Windows, a URL on this PC or LAN is blocked by the firewall on a Public network (docs/FOR-AGENTS.md).", "Confira a internet e o endereço: `shutup-and-run config get poll_url --reveal`. No Windows, uma URL neste PC ou na rede local é bloqueada pelo firewall em rede Pública (docs/FOR-AGENTS.md)."),
    ("POLL_NOT_APPROVED", "Nothing to do on this machine: ask the service to approve worker {}. It keeps asking by itself.", "Nada a fazer nesta máquina: peça ao serviço para aprovar o worker {}. Ele continua tentando sozinho."),
    ("POLL_HTTP_ERROR", "The poll URL answered with an error. Check the path and the query: `shutup-and-run config get poll_url --reveal`; fix with `shutup-and-run config set poll_url URL --apply`.", "A poll URL respondeu com erro. Confira o caminho e os parâmetros: `shutup-and-run config get poll_url --reveal`; corrija com `shutup-and-run config set poll_url URL --apply`."),
    ("POLL_RATE_LIMITED", "The poll URL asked this machine to slow down (429). Wait: the worker backs off by itself.", "A poll URL pediu para esta máquina ir mais devagar (429). Aguarde: o worker reduz o ritmo sozinho."),
    ("POLL_ERROR", "Check the URL and its query with `shutup-and-run config get poll_url --reveal`, then `shutup-and-run status`.", "Confira a URL e seus parâmetros com `shutup-and-run config get poll_url --reveal` e depois `shutup-and-run status`."),
    // job validate.
    ("JOB_INVALID_JSON", "Fix the JSON of the job file and run `shutup-and-run job validate FILE` again.", "Corrija o JSON do arquivo da tarefa e rode `shutup-and-run job validate ARQUIVO` de novo."),
    ("JOB_INVALID_FIELD", "Fix the field named in the error; docs/INTEGRATION-CONTRACT.md lists the fields of a job.", "Corrija o campo citado no erro; docs/INTEGRATION-CONTRACT.md lista os campos de uma tarefa."),
    ("JOB_IMAGE_NOT_ALLOWED", "Add the image: `shutup-and-run config set allowlist IMAGE --apply`, or validate as a polled task with `--poll`.", "Adicione a imagem: `shutup-and-run config set allowlist IMAGEM --apply`, ou valide como tarefa da poll URL com `--poll`."),
    ("JOB_NOT_FOUND", "Run `shutup-and-run jobs` to see the ids of this machine's jobs.", "Rode `shutup-and-run jobs` para ver os ids dos jobs desta máquina."),
    ("JOB_ID_AMBIGUOUS", "Give more characters of the id; `shutup-and-run jobs` lists them.", "Informe mais caracteres do id; `shutup-and-run jobs` lista todos."),
    ("JOB_LOG_MISSING", "Run `shutup-and-run jobs` to see how that job ended: a job that never started has no log, and a log is kept for 7 days.", "Rode `shutup-and-run jobs` para ver como esse job terminou: um job que não iniciou não tem log, e um log fica guardado por 7 dias."),
    ("LAST_JOB_FAILED", "Read what it printed: `shutup-and-run jobs logs {}`.", "Leia o que ele imprimiu: `shutup-and-run jobs logs {}`."),
    ("LAST_JOB_FAILED_NO_LOG", "Run `shutup-and-run jobs` to see why it ended; it left no output to read.", "Rode `shutup-and-run jobs` para ver por que ele terminou; ele não deixou saída para ler."),
    // Managed containers.
    ("MANAGED_INVALID", "Nothing was saved. Fix what the error names; `shutup-and-run managed --help` lists the fields and examples/managed/ has a file to copy.", "Nada foi salvo. Corrija o que o erro aponta; `shutup-and-run managed --help` lista os campos e examples/managed/ tem um arquivo para copiar."),
    ("MANAGED_NOT_FOUND", "Run `shutup-and-run managed list` and use one of the names it prints.", "Rode `shutup-and-run managed list` e use um dos nomes que ele imprime."),
    ("MANAGED_BUSY", "Wait for the running containers (`shutup-and-run jobs`), or stop the managed ones with `shutup-and-run managed stop NAME`, then change the mode again.", "Aguarde os containers em execução (`shutup-and-run jobs`), ou pare os gerenciados com `shutup-and-run managed stop NOME`, e mude o modo de novo."),
    ("MANAGED_MODE", "This machine runs its own managed containers and takes no job. Send the job to another machine, or run `shutup-and-run managed mode off` on this one while it is idle.", "Esta máquina roda seus próprios containers gerenciados e não aceita tarefas. Envie a tarefa para outra máquina, ou rode `shutup-and-run managed mode off` nesta enquanto estiver ociosa."),
    ("MANAGED_MODE_OFF", "Run `shutup-and-run managed mode on` while nothing is running; the worker then stops taking jobs from outside.", "Rode `shutup-and-run managed mode on` quando nada estiver rodando; o worker então para de pegar tarefas de fora."),
    ("MANAGED_DISABLED", "Run `shutup-and-run managed enable NAME`, then start it again.", "Rode `shutup-and-run managed enable NOME` e inicie de novo."),
    ("MANAGED_RUNNING", "Run `shutup-and-run managed stop NAME`, wait a few seconds, then remove it again.", "Rode `shutup-and-run managed stop NOME`, aguarde alguns segundos e remova de novo."),
    ("MANAGED_FAILED", "Run the command as root (Linux: `sudo`), with the same config as the service; then `shutup-and-run doctor`.", "Rode o comando como root (Linux: `sudo`), com a mesma config do serviço; depois `shutup-and-run doctor`."),
    // demo.
    ("DEMO_IMAGE_NOT_ALLOWED", "Name an allowed image with `--image`, or allow this one: `shutup-and-run config set allowlist {} --apply`.", "Indique uma imagem permitida com `--image`, ou permita esta: `shutup-and-run config set allowlist {} --apply`."),
    ("DEMO_JOB_INVALID", "Run `shutup-and-run config check` and fix what it reports.", "Rode `shutup-and-run config check` e corrija o que ele apontar."),
    ("JOB_FAILED", "Run `shutup-and-run config check` and fix what it reports.", "Rode `shutup-and-run config check` e corrija o que ele apontar."),
    ("ADMISSION_FAILED", "The machine is short of memory or disk, or paused. Run `shutup-and-run status` and free what it names.", "A máquina está com pouca memória ou disco, ou pausada. Rode `shutup-and-run status` e libere o que ele citar."),
    ("DEMO_TIMEOUT", "The demo container did not finish in time. Run `docker rm -f shutup-and-run-{}`, check the internet, then `shutup-and-run doctor`.", "O container da demo não terminou a tempo. Rode `docker rm -f shutup-and-run-{}`, confira a internet e depois `shutup-and-run doctor`."),
    ("CONTAINER_FAILED", "The image could not be downloaded or run. Check the internet of this machine (a restricted network may block the registry), then run the command again.", "A imagem não pôde ser baixada ou executada. Confira a internet desta máquina (uma rede restrita pode bloquear o registro) e rode o comando de novo."),
    ("DEMO_IMAGE_UNAVAILABLE", "The image has to be downloaded once. Check the internet, or run `docker pull {}`, then the demo again.", "A imagem precisa ser baixada uma vez. Confira a internet, ou rode `docker pull {}`, e depois a demo de novo."),
    ("IMAGE_FAILED", "The image could not be downloaded. Check the internet and run the demo again.", "A imagem não pôde ser baixada. Confira a internet e rode a demo de novo."),
    ("DEMO_JOB_FAILED", "The demo container exited with an error; its last lines are in `logs` (`--json`). Run `shutup-and-run doctor`, then the demo again.", "O container da demo terminou com erro; as últimas linhas estão em `logs` (`--json`). Rode `shutup-and-run doctor` e depois a demo de novo."),
    ("LIMITS_NOT_APPLIED", "Docker did not apply the limits. Update Docker, or on Windows run `shutup-and-run wsl reset`.", "O Docker não aplicou os limites. Atualize o Docker ou, no Windows, rode `shutup-and-run wsl reset`."),
    ("LIMITS_NOT_READ", "The limits could not be read back. Run the demo again; if it repeats, `shutup-and-run doctor --report`.", "Não foi possível ler os limites. Rode a demo de novo; se repetir, `shutup-and-run doctor --report`."),
    ("LIMITS_FAILED", "Docker did not apply the limits. Update Docker, or on Windows run `shutup-and-run wsl reset`.", "O Docker não aplicou os limites. Atualize o Docker ou, no Windows, rode `shutup-and-run wsl reset`."),
    ("DEMO_CLEANUP_FAILED", "A demo container was left behind. Run `docker rm -f shutup-and-run-{}`.", "Um container da demo ficou para trás. Rode `docker rm -f shutup-and-run-{}`."),
    ("CLEANUP_FAILED", "A demo container was left behind. Remove it: `docker rm -f` the container named in the detail.", "Um container da demo ficou para trás. Remova: `docker rm -f` no container citado no detalhe."),
    ("DEMO_WORKSPACE", "The demo could not create its temporary folder. Run it as root (Linux: `sudo`) and check free disk.", "A demo não conseguiu criar sua pasta temporária. Rode como root (Linux: `sudo`) e confira o disco livre."),
    ("WORKSPACE_FAILED", "The demo could not create its temporary folder. Run it as root (Linux: `sudo`) and check free disk.", "A demo não conseguiu criar sua pasta temporária. Rode como root (Linux: `sudo`) e confira o disco livre."),
    ("SIGNATURE_INVALID", "The signed PDF did not verify. Run `shutup-and-run certificate status` and the demo again.", "O PDF assinado não foi validado. Rode `shutup-and-run certificate status` e a demo de novo."),
    ("SIGNATURE_FAILED", "The signed PDF did not verify. Run `shutup-and-run certificate status` and the demo again.", "O PDF assinado não foi validado. Rode `shutup-and-run certificate status` e a demo de novo."),
    ("OUTPUT_NOT_WRITTEN", "Choose a folder you can write to with `--out FILE` and run the demo again.", "Escolha uma pasta onde você pode gravar com `--out ARQUIVO` e rode a demo de novo."),
    ("OUTPUT_FAILED", "Choose a folder you can write to with `--out FILE` and run the demo again.", "Escolha uma pasta onde você pode gravar com `--out ARQUIVO` e rode a demo de novo."),
    // The optional local certificate.
    ("CONSENT_REQUIRED", "Read the risk in the error. To accept it, repeat the command with `--accept-risk`.", "Leia o risco no erro. Para aceitar, repita o comando com `--accept-risk`."),
    ("CERTIFICATE_MISSING", "The local certificate is optional. To use one: `shutup-and-run certificate set --file FILE.pfx --accept-risk`; to stop asking for it: `shutup-and-run certificate disable`.", "O certificado local é opcional. Para usar um: `shutup-and-run certificate set --file ARQUIVO.pfx --accept-risk`; para não usar: `shutup-and-run certificate disable`."),
    ("CERTIFICATE_INVALID", "The file is not a readable .pfx/.p12. Export the certificate again with its private key and repeat `shutup-and-run certificate set`.", "O arquivo não é um .pfx/.p12 legível. Exporte o certificado de novo com a chave privada e repita `shutup-and-run certificate set`."),
    ("CERTIFICATE_PASSWORD_WRONG", "Wrong certificate password. Repeat `shutup-and-run certificate set` with the right one.", "Senha do certificado errada. Repita `shutup-and-run certificate set` com a senha certa."),
    ("CERTIFICATE_NO_PRIVATE_KEY", "Export the certificate again including the private key (.pfx) and repeat `shutup-and-run certificate set`.", "Exporte o certificado de novo incluindo a chave privada (.pfx) e repita `shutup-and-run certificate set`."),
    ("CERTIFICATE_EXPIRED", "The certificate expired. Get a new one and run `shutup-and-run certificate set` with it, or `shutup-and-run certificate disable`.", "O certificado venceu. Obtenha um novo e rode `shutup-and-run certificate set` com ele, ou `shutup-and-run certificate disable`."),
    ("CERTIFICATE_FAILED", "Run `shutup-and-run certificate status`; replace the certificate with `shutup-and-run certificate set`, or `shutup-and-run certificate disable`.", "Rode `shutup-and-run certificate status`; troque o certificado com `shutup-and-run certificate set`, ou `shutup-and-run certificate disable`."),
    ("CERTIFICATE_WARNING", "Run `shutup-and-run certificate status`; replace the certificate with `shutup-and-run certificate set`, or `shutup-and-run certificate disable`.", "Rode `shutup-and-run certificate status`; troque o certificado com `shutup-and-run certificate set`, ou `shutup-and-run certificate disable`."),
    ("CERTIFICATE_MOUNT_WRITABLE", "The container could write to the certificate folder. Run `shutup-and-run doctor --report` and open the issue link.", "O container conseguiu gravar na pasta do certificado. Rode `shutup-and-run doctor --report` e abra o link de issue."),
    ("MOUNT_FAILED", "The certificate was not visible in the container. Run `shutup-and-run certificate status` and the demo again.", "O certificado não apareceu no container. Rode `shutup-and-run certificate status` e a demo de novo."),
    ("OPENSSL_MISSING", "Install openssl (Linux: `sudo apt-get install -y openssl`); on Windows run `shutup-and-run wsl reset`.", "Instale o openssl (Linux: `sudo apt-get install -y openssl`); no Windows rode `shutup-and-run wsl reset`."),
    ("DEMO_SIGN_FAILED", "The signing demo needs an image with python3 and openssl: leave `--image` out to use the default. The container's last lines are in `logs` (`--json`).", "A demo de assinatura precisa de uma imagem com python3 e openssl: não passe `--image` para usar a padrão. As últimas linhas do container estão em `logs` (`--json`)."),
    // Windows.
    ("WSL_UNAVAILABLE", "In an administrator PowerShell run `wsl --install --no-distribution`, restart the PC, then `shutup-and-run wsl install`.", "Em um PowerShell de administrador rode `wsl --install --no-distribution`, reinicie o PC e depois `shutup-and-run wsl install`."),
    ("WSL_FAILED", "In an administrator PowerShell run `wsl --update`, restart the PC, then `shutup-and-run doctor`.", "Em um PowerShell de administrador rode `wsl --update`, reinicie o PC e depois `shutup-and-run doctor`."),
    ("DISTRIBUTION_MISSING", "Run `shutup-and-run wsl install`.", "Rode `shutup-and-run wsl install`."),
    ("DISTRIBUTION_FAILED", "Run `shutup-and-run wsl reset` to rebuild the distribution; the config is kept.", "Rode `shutup-and-run wsl reset` para reconstruir a distribuição; a config é mantida."),
    ("BINARY_FAILED", "Run `shutup-and-run wsl install` again: it puts the right binary in the distribution.", "Rode `shutup-and-run wsl install` de novo: ele coloca o binário certo na distribuição."),
    ("TASK_NOT_REGISTERED", "Run `shutup-and-run wsl task register` so the worker starts at logon.", "Rode `shutup-and-run wsl task register` para o worker iniciar no logon."),
    ("VERSION_MISMATCH", "Run `shutup-and-run wsl update` to put the Linux binary of this .exe's version in the distribution.", "Rode `shutup-and-run wsl update` para colocar na distribuição o binário Linux da mesma versão deste .exe."),
    ("UPDATE_AVAILABLE", "In PowerShell, as the user who installed, run the install line again (`irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex`): it updates the .exe and the distribution.", "No PowerShell, como o usuário que instalou, rode a linha de instalação de novo (`irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex`): ela atualiza o .exe e a distribuição."),
    ("TASK_WARNING", "Run `shutup-and-run wsl task register` so the worker starts at logon.", "Rode `shutup-and-run wsl task register` para o worker iniciar no logon."),
    ("WSL_LIMITS_WARNING", "Run `shutup-and-run wsl limits` to see what WSL2 may take; `shutup-and-run wsl limits --apply` sets the budget.", "Rode `shutup-and-run wsl limits` para ver quanto o WSL2 pode usar; `shutup-and-run wsl limits --apply` define o limite."),
    ("WSL_LIMITS_ABOVE_BUDGET", "Run `shutup-and-run wsl limits --apply` (it keeps every other line of .wslconfig), then restart WSL yourself: `shutup-and-run wsl stop`, `wsl --shutdown`, `shutup-and-run wsl start`.", "Rode `shutup-and-run wsl limits --apply` (mantém as outras linhas do .wslconfig) e reinicie o WSL você mesmo: `shutup-and-run wsl stop`, `wsl --shutdown`, `shutup-and-run wsl start`."),
    ("WSL_LIMITS_NOT_IN_EFFECT", "The limits apply when WSL restarts: `shutup-and-run wsl stop`, `wsl --shutdown` (it stops every WSL distribution of this user), `shutup-and-run wsl start`.", "Os limites valem quando o WSL reinicia: `shutup-and-run wsl stop`, `wsl --shutdown` (para todas as distribuições WSL deste usuário), `shutup-and-run wsl start`."),
    // Internet sharing (`internet`), on any OS.
    ("INTERNET_NOT_RUNNING", "Run `shutup-and-run internet on --relay HOST:PORT` again with the same relay: it starts the process again, and what starts it at logon or boot.", "Rode `shutup-and-run internet on --relay HOST:PORTA` de novo com o mesmo relay: ele inicia o processo de novo, e o que o inicia no logon ou no boot."),
    ("INTERNET_SETTINGS_UNREADABLE", "internet.json holds this PC's id and password and does not read, so nothing is made over it: fix the file, or run `shutup-and-run internet off --forget` and join again as a new PC.", "O internet.json guarda o id e a senha deste PC e não pode ser lido, então nada é gravado por cima: corrija o arquivo, ou rode `shutup-and-run internet off --forget` e entre de novo como um PC novo."),
    ("INTERNET_RELAY_CERTIFICATE", "The relay {} presented a certificate this PC does not trust, and it never falls back to plain TCP: check this PC's clock and the certificate's name and date, then join again with a new invitation.", "O relay {} apresentou um certificado em que este PC não confia, e ele nunca volta para TCP sem criptografia: confira o relógio deste PC e o nome e a validade do certificado, e entre de novo com um convite novo."),
    ("INTERNET_RELAY_UNREACHABLE", "Check that this PC reaches {} (`Test-NetConnection HOST -Port PORT` on Windows, `nc -vz HOST PORT` on Linux) and that the relay runs; it reconnects by itself.", "Confira se este PC alcança {} (`Test-NetConnection HOST -Port PORTA` no Windows, `nc -vz HOST PORTA` no Linux) e se o relay está no ar; ele reconecta sozinho."),
    ("INTERNET_REFUSED", "The relay says why on this line. A token: `shutup-and-run internet on --relay HOST:PORT --token TOKEN` with the operator's. An id in use: the same with `--id NEW-NAME` or a new `--login`.", "O relay diz o motivo nesta linha. Token: `shutup-and-run internet on --relay HOST:PORTA --token TOKEN` com o do operador. Id em uso: o mesmo com `--id NOVO-NOME` ou um novo `--login`."),
    ("TERMUX_API_MISSING", "Install it so a low battery holds new connections: `pkg install termux-api`, and the Termux:API app from F-Droid.", "Instale para a bateria fraca segurar novas conexões: `pkg install termux-api`, e o app Termux:API pelo F-Droid."),
    ("TERMUX_API_NO_ANSWER", "Install the Termux:API app from F-Droid (the same source as Termux), open it once, and set its battery use to Unrestricted.", "Instale o app Termux:API pelo F-Droid (a mesma origem do Termux), abra uma vez e deixe a bateria dele Sem restrições."),
    ("INTERNET_NOT_ON_WIFI", "New connections start again by themselves on Wi-Fi; to share mobile data too, run `shutup-and-run internet on --relay HOST:PORT --mobile-data` again with the same relay.", "Novas conexões voltam sozinhas no Wi-Fi; para compartilhar também os dados móveis, rode de novo `shutup-and-run internet on --relay HOST:PORTA --mobile-data` com o mesmo relay."),
    ("ANDROID_NO_CONTAINERS", "On a phone only internet sharing runs: `shutup-and-run internet on --relay HOST:PORT` (docs/INTERNET.md, Android).", "Num celular só roda o compartilhamento de internet: `shutup-and-run internet on --relay HOST:PORTA` (docs/INTERNET.md, Android)."),
    ("INTERNET_WAITING", "New connections resume by themselves when the reason on this line ends. `shutup-and-run internet resume` (or `resume`, for the worker's) ends a pause; `internet on ... --metered` accepts a metered network, `--max-day` sets the daily limit.", "Novas conexões voltam sozinhas quando o motivo desta linha acabar. `shutup-and-run internet resume` (ou `resume`, a do worker) encerra uma pausa; `internet on ... --metered` aceita rede limitada, `--max-day` define o limite diário."),
    // The monitor of servers (`monitor`), on the owner's PC.
    ("MONITOR_UNREACHABLE", "Check that the server runs (`sudo systemctl status shutup-and-run`) and that its firewall lets this PC in on 8787 (`sudo ufw allow from YOUR_IP to any port 8787 proto tcp`); the monitor keeps trying.", "Confira se o servidor está no ar (`sudo systemctl status shutup-and-run`) e se o firewall libera este PC na 8787 (`sudo ufw allow from SEU_IP to any port 8787 proto tcp`); o monitor continua tentando."),
    ("MONITOR_TOKEN_REJECTED", "Read the token on the server with `sudo shutup-and-run config get token --reveal` and save it with Edit; the monitor stopped so that three wrong tries do not ban this PC.", "Leia o token no servidor com `sudo shutup-and-run config get token --reveal` e salve em Editar; o monitor parou para que três erros não banam este PC."),
    ("MONITOR_BANNED", "On the server run `sudo shutup-and-run bans list` and `sudo shutup-and-run bans lift YOUR_IP`, fix the token with Edit, then click Try again.", "No servidor rode `sudo shutup-and-run bans list` e `sudo shutup-and-run bans lift SEU_IP`, corrija o token em Editar e clique em Tentar de novo."),
    ("MONITOR_CERT_CHANGED", "Compare it with `sudo openssl x509 -in /etc/shutup-and-run/cert.pem -noout -fingerprint -sha256` on the server, and save the new fingerprint with Edit only if it is that one.", "Compare com `sudo openssl x509 -in /etc/shutup-and-run/cert.pem -noout -fingerprint -sha256` no servidor e salve a nova impressão digital em Editar só se for essa."),
    ("MONITOR_SERVER_ERROR", "Run `sudo shutup-and-run doctor` on the server and follow the hint of each failed line; the monitor keeps trying.", "Rode `sudo shutup-and-run doctor` no servidor e siga a dica de cada linha que falhou; o monitor continua tentando."),
    ("MONITOR_FILE_INVALID", "Fix or move the monitor.json named in the error, then start `shutup-and-run monitor` again and use Recover, under More.", "Corrija ou mova o monitor.json citado no erro, inicie `shutup-and-run monitor` de novo e use Recuperar, em Mais."),
    ("MONITOR_NOT_STARTED", "Run `shutup-and-run monitor off`, end any shutup-and-run.exe left in Task Manager (Details tab), then run `shutup-and-run monitor on` again.", "Rode `shutup-and-run monitor off`, encerre qualquer shutup-and-run.exe que sobrou no Gerenciador de Tarefas (aba Detalhes) e rode `shutup-and-run monitor on` de novo."),
    ("MONITOR_RELAY_UNREACHABLE", "Check that the relay runs 0.2.41 or later (`sudo systemctl status shutup-and-run-relay`) and that this PC reaches its port for PCs, 7000, the address you saved; the monitor keeps trying.", "Confira se o relay roda a 0.2.41 ou mais nova (`sudo systemctl status shutup-and-run-relay`) e se este PC alcança a porta dos PCs, 7000, no endereço salvo; o monitor continua tentando."),
    ("MONITOR_RELAY_REFUSED", "Save the relay's operator token with Edit (RELAY_ADMIN_TOKEN, or /etc/shutup-and-run/relay_admin_token; a relay without TLS may have one token only): the PCs' token opens no list.", "Salve em Editar o token do operador do relay (RELAY_ADMIN_TOKEN, ou /etc/shutup-and-run/relay_admin_token; um relay sem TLS pode ter um token só): o token dos PCs não abre a lista."),
    // What the monitor notices (src/observe.rs, 0.2.59): advice, never an action.
    ("OBSERVE_HOST_BUSY_WITHOUT_JOBS", "Something outside shutup-and-run is using the CPU: on the server run `top -o %CPU` and `docker stats --no-stream`, and stop what you do not recognize (a miner looks like this).", "Algo fora do shutup-and-run está usando a CPU: no servidor rode `top -o %CPU` e `docker stats --no-stream` e pare o que você não reconhece (um minerador tem esta cara)."),
    ("OBSERVE_HOST_LOAD_ABOVE_JOBS", "The jobs explain only part of the load: on the server run `top -o %CPU` and `docker stats --no-stream` and look at what is not a job.", "Os jobs explicam só parte da carga: no servidor rode `top -o %CPU` e `docker stats --no-stream` e olhe o que não é job."),
    ("OBSERVE_DISK_RUNNING_OUT", "On the server run `sudo du -xh --max-depth=2 / | sort -h | tail` to see what grows, and `docker system df` for what Docker keeps; then `sudo shutup-and-run doctor`.", "No servidor rode `sudo du -xh --max-depth=2 / | sort -h | tail` para ver o que cresce e `docker system df` para o que o Docker guarda; depois `sudo shutup-and-run doctor`."),
    ("OBSERVE_JOB_CPU_SUSTAINED", "Open the job's log on the monitor and compare it with the image's usual run; cancel it if you do not recognize the work, and check who pushed that image.", "Abra o log do job no monitor e compare com a execução normal da imagem; cancele se não reconhecer o trabalho e confira quem publicou essa imagem."),
    ("OBSERVE_JOB_OVERRUNNING", "Open the job's log on the monitor: if it is stuck, cancel it; if this image now takes longer, give its requests a timeout that fits.", "Abra o log do job no monitor: se travou, cancele; se esta imagem agora demora mais, dê às requisições dela um timeout que caiba."),
    ("OBSERVE_JOB_SILENT", "Open the job's log on the monitor and, if you can, the machine's desktop: a script stuck on a window or a site prints nothing; cancel it if it is stuck.", "Abra o log da tarefa no monitor e, se puder, a área de trabalho da máquina: um script preso numa janela ou num site não escreve nada; cancele se estiver travado."),
    ("OBSERVE_JOB_NETWORK_UNUSUAL", "Open the job's log on the monitor and check where it sends data; cancel it if that is not its work, and check the image's version.", "Abra o log do job no monitor e confira para onde ele envia dados; cancele se esse não for o trabalho dele e confira a versão da imagem."),
    ("OBSERVE_IMAGE_VERSIONS_DIFFER", "This server runs another version of an image your other servers run: prepare the one you mean here (Prepare image on the monitor) and send it by that tag, or Acknowledge it if the difference is on purpose.", "Este servidor roda outra versão de uma imagem que seus outros servidores rodam: prepare aqui a que você quer (Preparar imagem no monitor) e envie por essa tag, ou Reconheça se a diferença for de propósito."),
    ("OBSERVE_IMAGE_FAMILY_NEW", "Check that this image is one you or your orchestrator meant to run on this server; Acknowledge it if so, otherwise take it off in Permissions, on the server's card.", "Confira se esta imagem é uma que você ou seu orquestrador quis rodar neste servidor; Reconheça se for, senão tire-a em Permissões, no card do servidor."),
    ("OBSERVE_ALLOWLIST_CHANGED", "If you or your team did not change it, open Permissions on that server's card, take off what you do not know and change the server's token.", "Se não foi você nem sua equipe, abra Permissões no card desse servidor, tire o que não reconhece e troque o token do servidor."),
    ("OBSERVE_SERVER_RESTARTED", "If you did not restart or update it, on the server run `sudo journalctl -u shutup-and-run --since -2h` to see why it stopped.", "Se você não reiniciou nem atualizou, no servidor rode `sudo journalctl -u shutup-and-run --since -2h` para ver por que ele parou."),
    ("OBSERVE_VERSION_CHANGED", "If you did not update it, on the server run `sudo journalctl -u shutup-and-run --since -1d` and check who changed /usr/local/bin/shutup-and-run.", "Se você não atualizou, no servidor rode `sudo journalctl -u shutup-and-run --since -1d` e confira quem trocou o /usr/local/bin/shutup-and-run."),
    ("OBSERVE_RELAY_FLAGS", "Open the relay on the monitor, look at the flagged PCs and the addresses with wrong logins, and Suspend a PC whose password may be in other hands.", "Abra o relay no monitor, olhe os PCs marcados e os endereços com logins errados e Suspenda o PC cuja senha pode estar com outra pessoa."),
    ("OBSERVE_PC_PUBLIC_JOINED", "Open the relay on the monitor and Approve the PC from the public invitation if you know it, or Suspend it.", "Abra o relay no monitor e Aprove o PC do convite público se você o conhece, ou Suspenda."),
    ("OBSERVE_PANEL_WRONG_TRIES", "Look at the panel's access log for the addresses; if one keeps trying, block it at your reverse proxy, and rotate a link that may have leaked.", "Veja os endereços no log de acesso do painel; se um insiste, bloqueie no seu proxy reverso e rotacione um link que possa ter vazado."),
    ("OBSERVE_PANEL_NEW_ADDRESS", "If that sign-in was not you, run `shutup-and-run monitor web-credential` at the panel's terminal: a new credential ends every session.", "Se esse login não foi você, rode `shutup-and-run monitor web-credential` no terminal do painel: uma credencial nova encerra todas as sessões."),
    ("OBSERVE_BEAT_SILENT", "Check the machine and the script on /beats: if it was retired, remove it there; one not heard for 45 days is forgotten by itself.", "Confira a máquina e o script em /beats: se ele foi aposentado, remova-o lá; o que fica 45 dias sem sinal é esquecido sozinho."),
    ("OBSERVE_BEAT_LATE", "Wait for its next sign or check the machine; the usual interval is learned from its last runs.", "Espere o próximo sinal ou confira a máquina; o intervalo normal é aprendido das últimas execuções."),
    ("OBSERVE_BEAT_FAILED", "Its last sign said ok=false: look at the script on that machine; the line goes when a sign says otherwise.", "O último sinal disse ok=false: veja o script naquela máquina; a linha some quando um sinal disser o contrário."),
    ("HOST_PROCESS_BUSY", "A process that is not a job keeps a CPU busy: on the server run `ps -o pid,user,etime,args -p PID` with the pid from diagnostics, and stop it if you did not start it (a miner looks like this).", "Um processo que não é job ocupa uma CPU: no servidor rode `ps -o pid,user,etime,args -p PID` com o pid do diagnóstico e pare-o se não foi você que iniciou (um minerador tem esta cara)."),
    ("HOST_CONTAINER_FOREIGN", "Containers that are not jobs run on this server: check each image in `docker ps`, and remove what you did not put there with `docker rm -f ID`.", "Há containers que não são jobs rodando neste servidor: confira cada imagem em `docker ps` e remova o que não foi você que colocou, com `docker rm -f ID`."),
    ("HOST_CONTAINER_PRIVILEGED", "A privileged container can take the whole server: if you did not start it, run `docker rm -f ID` now and look at what else changed (`shutup-and-run diagnostics`).", "Um container privilegiado pode tomar o servidor inteiro: se não foi você que iniciou, rode `docker rm -f ID` agora e veja o que mais mudou (`shutup-and-run diagnostics`)."),
    ("HOST_PORT_SENSITIVE", "A service that answers without a password listens beyond loopback: bind it to 127.0.0.1 or close the port in the firewall (`ufw deny PORT`), then check it from outside.", "Um serviço que responde sem senha escuta além do loopback: prenda-o em 127.0.0.1 ou feche a porta no firewall (`ufw deny PORTA`) e confira de fora."),
    ("HOST_MEMORY_PRESSURE", "Processes wait for memory: on the server run `top -o %MEM` and `docker stats --no-stream`, then lower `max_slots` or `max_job_memory`, or stop what is not a job.", "Processos esperam por memória: no servidor rode `top -o %MEM` e `docker stats --no-stream`, depois reduza `max_slots` ou `max_job_memory`, ou pare o que não é job."),
    ("HOST_LOG_UNBOUNDED", "A container's log grows with no limit: in its Compose file set `logging: {driver: json-file, options: {max-size: \"50m\", max-file: \"3\"}}` and run `docker compose up -d`, which recreates it.", "O log de um container cresce sem limite: no Compose dele ponha `logging: {driver: json-file, options: {max-size: \"50m\", max-file: \"3\"}}` e rode `docker compose up -d`, que recria o container."),
    ("HOST_VAR_LOG_LARGE", "/var/log is large: on the server run `sudo du -xh --max-depth=1 /var/log | sort -h | tail` and `sudo journalctl --vacuum-size=500M`.", "/var/log está grande: no servidor rode `sudo du -xh --max-depth=1 /var/log | sort -h | tail` e `sudo journalctl --vacuum-size=500M`."),
    ("HOST_ROOT_ACCOUNT_EXTRA", "An account besides root has uid 0: if you did not create it, treat the server as taken: lock it with `sudo usermod -L NAME`, and rebuild the server from a clean image.", "Uma conta além do root tem uid 0: se não foi você que criou, trate o servidor como invadido: bloqueie com `sudo usermod -L NOME` e reconstrua o servidor a partir de uma imagem limpa."),
    ("HOST_PERSISTENCE_CHANGED", "Something that starts again by itself changed (a unit, a cron file, an account, SSH keys): check each name on the server; Acknowledge it if it was you.", "Algo que volta a rodar sozinho mudou (uma unit, um cron, uma conta, chaves SSH): confira cada nome no servidor; Reconheça se foi você."),
    ("HOST_OOM_KILLS", "The kernel killed processes for memory: on the server run `sudo journalctl -k --since -1h | grep -i oom` to see which, then lower `max_slots` or `max_job_memory`.", "O kernel matou processos por falta de memória: no servidor rode `sudo journalctl -k --since -1h | grep -i oom` para ver quais, depois reduza `max_slots` ou `max_job_memory`."),
];

/// The same codes on a Windows server (0.3.15), where the catalogue's step
/// is a Linux command.
pub const ON_WINDOWS: &[(&str, &str, &str)] = &[
    ("OBSERVE_DISK_RUNNING_OUT", "Clean now on the server's card deletes its old temporary files; then, on the server, Settings, System, Storage says what is left.", "Limpar agora no cartão do servidor apaga os temporários antigos; depois, no servidor, Configurações, Sistema, Armazenamento diz o que sobrou."),
    ("DISK_NEAR_MINIMUM", "Clean now on the server's card deletes its old temporary files; then, on the server, Settings, System, Storage says what is left.", "Limpar agora no cartão do servidor apaga os temporários antigos; depois, no servidor, Configurações, Sistema, Armazenamento diz o que sobrou."),
    ("LOW_DISK", "Free disk space on the server: Clean now on its card, or Settings, System, Storage. To ask for less: `shutup-and-run config set min_free_disk 2g --apply`.", "Libere espaço em disco no servidor: Limpar agora no cartão dele, ou Configurações, Sistema, Armazenamento. Para exigir menos: `shutup-and-run config set min_free_disk 2g --apply`."),
    ("OBSERVE_SERVER_RESTARTED", "If you did not restart or update it, on the server see Windows Update's history and `shutup-and-run doctor` in PowerShell.", "Se você não reiniciou nem atualizou, no servidor veja o histórico do Windows Update e rode `shutup-and-run doctor` no PowerShell."),
    ("OBSERVE_VERSION_CHANGED", "If you did not update it, check who signs in to the server and changed C:\\ProgramData\\shutup-and-run\\shutup-and-run.exe.", "Se você não atualizou, confira quem entra no servidor e trocou o C:\\ProgramData\\shutup-and-run\\shutup-and-run.exe."),
    ("OBSERVE_HOST_BUSY_WITHOUT_JOBS", "Something outside shutup-and-run is using the CPU: on the server open Task Manager, sort by CPU, and close what you do not recognize.", "Algo fora do shutup-and-run está usando a CPU: no servidor abra o Gerenciador de Tarefas, ordene por CPU e feche o que não reconhecer."),
    ("OBSERVE_HOST_LOAD_ABOVE_JOBS", "The jobs explain only part of the load: on the server open Task Manager, sort by CPU, and look at what is not a job.", "Os jobs explicam só parte da carga: no servidor abra o Gerenciador de Tarefas, ordene por CPU e olhe o que não é job."),
];

/// The hint of a code about a server: `ON_WINDOWS` for a Windows one.
pub fn hint_on(windows: bool, code: &str, lang: Lang) -> &'static str {
    match ON_WINDOWS.iter().find(|(known, _, _)| *known == code) {
        Some((_, en, _)) if windows && lang == Lang::En => en,
        Some((_, _, pt)) if windows => pt,
        _ => hint_in(code, lang),
    }
}

pub fn hint_in(code: &str, lang: Lang) -> &'static str {
    let (en, pt) = CATALOG
        .iter()
        .find(|(known, _, _)| *known == code)
        .map(|(_, en, pt)| (*en, *pt))
        .unwrap_or(GENERIC);
    match lang {
        Lang::En => en,
        Lang::Pt => pt,
    }
}

/// The hint of a code in the configured language. Never empty.
pub fn hint(code: &str) -> &'static str {
    hint_on(crate::native::here(), code, lang())
}

/// The last step before a JSON answer is printed: a failure gets a `code`
/// when it has none (from the exit code) and a `hint`.
pub fn attach(json: &mut Value, exit_code: u8) {
    if json.get("ok") != Some(&Value::Bool(false)) || json.get("hint").is_some() {
        return;
    }
    let code = match json.get("code").and_then(Value::as_str) {
        Some(code) if code != "OK" => code.to_string(),
        _ => match exit_code {
            crate::cli::EXIT_USAGE => "USAGE",
            crate::cli::EXIT_INVALID => "INVALID_VALUE",
            _ => "FAILED",
        }
        .to_string(),
    };
    json["hint"] = Value::String(hint(&code).to_string());
    // One sentence under both names: `fix` is what 0.2.8 called it.
    if json.get("fix").is_some() {
        json["fix"] = json["hint"].clone();
    }
    json["code"] = Value::String(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every string in the sources shaped like a code: `"SOME_CODE"`. That
    /// is wider than the codes, so a code built in any way is still found;
    /// the few other names of that shape are listed here.
    fn codes_in(source: &str) -> Vec<String> {
        const NOT_CODES: &[&str] = &[
            "DEMO_PDF_BEGIN",
            "DEMO_PDF_END",
            "DEMO_SCRIPT",
            "XDG_CONFIG_HOME",
        ];
        source
            .split('"')
            .filter(|word| {
                word.contains('_')
                    && word.starts_with(|c: char| c.is_ascii_uppercase())
                    && word
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                    && !word.starts_with("SHUTUP_AND_RUN_")
                    && !word.starts_with("SHUR_")
                    && !word.starts_with("CARGO_")
                    && !NOT_CODES.contains(word)
            })
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn no_error_or_warning_code_is_without_a_hint_in_both_languages() {
        let sources = [
            include_str!("cli.rs"),
            include_str!("cli/checks.rs"),
            include_str!("cli/doctor.rs"),
            include_str!("cli/pause.rs"),
            include_str!("cli/settings.rs"),
            include_str!("devx.rs"),
            include_str!("wsl.rs"),
            include_str!("wsl/doctor.rs"),
            include_str!("wsl/download.rs"),
            include_str!("wsl/install.rs"),
            include_str!("wsl/limits.rs"),
            include_str!("wsl/readings.rs"),
            include_str!("wsl/supervise.rs"),
            include_str!("wsl/tasks.rs"),
            include_str!("wsl/update.rs"),
            include_str!("certificate.rs"),
            include_str!("jobs.rs"),
            include_str!("safety.rs"),
            include_str!("screen.rs"),
            include_str!("reach.rs"),
            include_str!("monitor.rs")
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default(),
            include_str!("monitor/book.rs"),
            include_str!("monitor/command.rs"),
            include_str!("monitor/kept.rs"),
            include_str!("monitor/pages.rs"),
            include_str!("monitor/requests.rs"),
            include_str!("monitor/servers.rs"),
            include_str!("monitor/talk.rs"),
            include_str!("monitor/upkeep.rs"),
            include_str!("observe.rs")
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default(),
            include_str!("diagnostics.rs")
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default(),
            include_str!("robotfiles.rs"),
            include_str!("permits.rs"),
            include_str!("apps.rs"),
            // Its tests name env variables, which have the shape of a code.
            include_str!("managed.rs")
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default(),
        ];
        let mut codes: Vec<String> = sources.iter().flat_map(|s| codes_in(s)).collect();
        codes.sort();
        codes.dedup();
        assert!(codes.len() > 40, "the scan found {} codes", codes.len());
        for code in [
            "DOCKER_UNAVAILABLE",
            "CERTIFICATE_PASSWORD_WRONG",
            "JOB_INVALID_JSON",
        ] {
            assert!(codes.iter().any(|c| c == code), "the scan missed {code}");
        }
        let fine = |code: &str| code.ends_with("_OK") || code.ends_with("_VALID") || code == "OK";
        for code in codes.iter().filter(|c| !fine(c)) {
            assert!(
                CATALOG.iter().any(|(known, _, _)| known == code),
                "{code} has no hint in src/hints.rs"
            );
        }
        // Each entry once, both languages filled in and different.
        for (i, (code, en, pt)) in CATALOG.iter().enumerate() {
            assert!(!en.is_empty() && !pt.is_empty() && en.len() < 260, "{code}");
            assert!(
                !CATALOG[..i].iter().any(|(other, _, _)| other == code),
                "{code} twice"
            );
        }
        assert!(hint_in("WORKER_PAUSED", Lang::Pt).starts_with("Rode"));
        assert!(hint_in("WORKER_PAUSED", Lang::En).starts_with("Run"));
        // A code nobody listed still tells the person what to do.
        assert!(!hint_in("SOMETHING_NEW", Lang::En).is_empty());
        assert!(hint_in("SOMETHING_NEW", Lang::Pt).contains("doctor --report"));
    }

    #[test]
    fn a_windows_servers_hint_names_no_linux_command() {
        for (code, en, pt) in ON_WINDOWS {
            assert!(CATALOG.iter().any(|(known, _, _)| known == code), "{code}");
            assert!(en.len() < 260 && en != pt, "{code}");
            for text in [en, pt] {
                for linux in ["sudo", "journalctl", "docker", "/usr/", "top -o"] {
                    assert!(!text.contains(linux), "{code}: {text}");
                }
            }
            assert_eq!(hint_on(true, code, Lang::En), *en);
            assert_eq!(hint_on(true, code, Lang::Pt), *pt);
            assert_eq!(hint_on(false, code, Lang::En), hint_in(code, Lang::En));
        }
        assert_eq!(
            hint_on(true, "WORKER_PAUSED", Lang::Pt),
            hint_in("WORKER_PAUSED", Lang::Pt)
        );
    }

    #[test]
    fn a_failure_gets_a_code_and_a_hint_and_a_success_gets_neither() {
        let mut usage = serde_json::json!({"ok": false, "error": "unknown option --x"});
        attach(&mut usage, crate::cli::EXIT_USAGE);
        assert_eq!(usage["code"], "USAGE");
        assert!(usage["hint"].as_str().unwrap().contains("--help"));

        let mut coded = serde_json::json!({"ok": false, "code": "JOB_INVALID_JSON"});
        attach(&mut coded, crate::cli::EXIT_INVALID);
        assert_eq!(coded["code"], "JOB_INVALID_JSON");
        assert!(coded["hint"].as_str().unwrap().contains("job validate"));

        let mut fine = serde_json::json!({"ok": true});
        attach(&mut fine, 0);
        assert!(fine.get("hint").is_none() && fine.get("code").is_none());
    }

    /// FOR-AGENTS.md is where an agent reads the catalogue.
    #[test]
    fn the_guide_for_agents_lists_every_code() {
        let guide = include_str!("../docs/FOR-AGENTS.md");
        for (code, _, _) in CATALOG {
            assert!(
                guide.contains(&format!("`{code}`")),
                "{code} is not in docs/FOR-AGENTS.md"
            );
        }
        for (_, en, pt) in ON_WINDOWS {
            assert!(guide.contains(en) && guide.contains(pt), "{en}");
        }
    }
}
