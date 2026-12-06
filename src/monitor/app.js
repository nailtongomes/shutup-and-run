// shutup-and-run monitor: the page. It talks only to this process
// (/api/...), which talks to the servers. No library, nothing from outside.
"use strict";

const store = {
  get(key) { try { return localStorage.getItem(key); } catch (_) { return null; } },
  set(key, value) { try { localStorage.setItem(key, value); } catch (_) { /* a private window */ } },
};
// The worker's `language` on this PC, until the person presses EN/PT.
const LANG = (store.get("monitor.lang") || document.documentElement.dataset.lang) === "pt" ? "pt" : "en";
const T = {
  en: {
    add: "+ Add server", export: "Save snapshot", import: "Restore snapshot", docs: "Docs", web_link: "Client links and access",
    add_title: "Add a server", edit_title: "Edit {}", save: "Save", cancel: "Cancel",
    f_name: "Name", f_url: "Address (https://IP:8787)", f_token: "Token (SHUTUP_AND_RUN_TOKEN of the server)",
    f_fp: "Certificate fingerprint (SHA-256)", read_fp: "Read from the server",
    fp_note: "then compare it with the one the install printed.",
    token_keep: "Leave it empty to keep the saved token.", token_new: "Saved on this PC only, in monitor.json (mode 600). Never shown again.",
    fp_read: "Read: {}. Compare it with what the server's install printed before saving.",
    none: "No server yet. Add one with its address, its token and its certificate's fingerprint.",
    first: "Reading…", slots: "Slots", free: "free: {}", state: "State", accepting: "Accepting",
    draining: "Paused (draining)", load: "Load (1 min)", cpus: "{} CPUs", memory: "Memory available",
    disk: "Disk free", min_total: "minimum {} · total {}", min: "minimum {}", cleanup: "Last cleanup",
    never: "never", cleaned: "{} images, {} freed", shortage: "Short of {}: {} free, {} needed. New jobs are refused until it clears.",
    chart_slots: "Slots used, last 30 min", chart_mem: "Memory available, last 30 min",
    used: "used", total: "total", available: "available", minimum: "minimum", ago_30: "-30 min", now: "now",
    jobs: "Running jobs", no_jobs: "No job running.", id: "id", job_key: "job_key", ckey: "concurrency_key",
    image: "image", phase: "phase", running_for: "running for", cpu: "CPU", mem_peak: "memory peak",
    cancel_job: "Cancel", confirm_cancel: "Cancel job {} ({}) on {}?\n\nIts container is stopped now; its callback says launcher_kill.",
    take_control: "Take control", confirm_screen: "Take control of job {} on {}?\n\nIts screen opens in a tab of its own, with your mouse and keyboard. One job at a time: another job's screen closes this one.",
    screen_taken: "The screen of job {} is open in its tab.", screen_bar: "Controlling the screen of job {} on {}.", screen_open: "Open again", screen_close: "Close",
    screen_closed: "Screen closed.", screen_popup: "The browser blocked the tab: open {}",
    relay_new_server: "+ New server", relay_servers: "Servers through it: {}", srv_up: "{} (connected)", srv_down: "{} (not connected)",
    ns_title: "New server through relay {}", ns_id: "Name (its id on the relay)", ns_allow: "Images it may run (optional, comma separated)",
    ns_note: "Run this line on the Linux server, as root. It needs no public address, domain or open port: it dials this relay, and this monitor reaches it at {}. It is on your list already, and its token is kept here.",
    ns_once: "Shown once: it carries the server's token and its password on the relay.", ns_make: "Make the line",
    cancelled: "Job {} cancelled.", images: "Images prepared", no_images: "None since the service started. Prepare one with POST /v1/images/pull (see Docs).",
    prepare_failures: "Preparations that failed: {}", refusals: "Refused since the service started", no_refusals: "None.",
    ended: "Ended jobs in the history", averages: "Pulls: {} (average {} s) · starts: {} (average {} s)",
    server: "Server", url: "Address", fingerprint: "Fingerprint", checked: "Last read", ok_at: "Last answer",
    edit: "Edit", remove: "Remove", confirm_remove: "Remove {} from this monitor? Its token is deleted from this PC.",
    retry: "Try again", retry_warn: "Each wrong try counts toward the server's ban (auth_failures).",
    since: "since {}", data_from: "Showing what it answered at {}.", stopped: "Not reading this server until you change the token or try again.",
    footer: "Each server is read every {} s. Charts: 30 minutes, in this process's memory only. List: {}",
    local_down: "The monitor process does not answer. Is `shutup-and-run monitor` running?",
    bad_file: "That file is not a monitor snapshot: {}",
    mode: "mode {}", profile: "profile {}", starting: "starting", running: "running", pull: "pull {}",
    log: "Log", ended_title: "Ended lately", no_ended: "No job ended yet.", old_server: "This server is older than 0.2.38: it does not list ended jobs.",
    ended_at: "ended", duration: "took", exit: "exit", reason: "reason",
    log_refresh: "Refresh", log_download: "Download", log_close: "Close", log_empty: "(nothing printed)", log_meta: "{} · {} · the last 200 lines the container printed",
    token_placeholder: "YOUR_TOKEN", tpl_pick: "templates…", tpl_load: "Load", tpl_save: "Save as…", tpl_delete: "Delete", tpl_name: "Template name:",
    tpl_saved: "Template {} saved.", tpl_loaded: "Loaded {}.", tpl_loaded_server: "Loaded {} (made for {}).", tpl_confirm_delete: "Delete template {}?",
    local_missing: "Not in Values yet: {}. Add them before pushing.",
    copy_curl: "Copy as curl", copy_n8n: "Copy as n8n node",
    copy_curl_note: "Copied. In n8n: HTTP Request → Import cURL. The token is YOUR_TOKEN: use a Header Auth credential (Authorization: Bearer …). {i} is 1, {run} the time now; Values show as REPLACE_ME_NAME.",
    copy_n8n_note: "Copied. Paste it on the n8n canvas (Ctrl+V), then pick a Header Auth credential (Authorization: Bearer …). {i} is {{ $json.i }}, {run} is {{ $execution.id }}; Values show as REPLACE_ME_NAME; the certificate check is off, as for a self-signed one.",
    copy_manual: "Copy it from the box below.",
    tools_title: "Server actions:", image_intro: "Prepare an image (POST /v1/images/pull): on the server profile a job runs only an image prepared before. The server pulls it in the background.",
    image_pull: "Prepare image", image_check: "Check", confirm_image: "Prepare {} on {}?", image_state: "{}: {}",
    pause: "Pause server", resume: "Resume server", confirm_pause: "Pause {}? New jobs are refused with 503 draining; the running ones finish.", confirm_resume: "Resume {}? It takes new jobs again.",
    paused_ok: "{} is paused.", resumed_ok: "{} takes jobs again.",
    kv_title: "Values", kv_intro: "Named values for requests and templates: write {{kv.NAME}} and the monitor puts the value in when it pushes. Kept on this PC in monitor.json (mode 600), in the export, never shown again here.",
    kv_save: "Save value", kv_saved: "{} saved.", kv_none: "No value yet.", kv_confirm_remove: "Remove the value {}?",
    notify_on: "Alerts: on", notify_off: "Alerts: off", notify_denied: "The browser blocked notifications for this page.",
    alert_disk: "Disk near its minimum", push_title: "Push jobs to", push_intro: "The same request as POST /v1/jobs, sent count times, each once. Every {i} becomes 1, 2, 3…, and {run} a new value on every push (its UTC time). A job_key runs once on a server: sent again, it answers 200 with the job it already ran. So a job_key with {i} alone makes sending the same burst again safe, and one with {run} too is a new run every time. Nothing is kept or retried: a refused job is listed with its reason.",
    push_request: "Request (JSON)", push_count: "Count", push_send: "Push", push_docs: "curl and Python",
    local_load: "From a task of this PC", local_pick: "choose a managed container…", local_none: "This PC has no managed container.",
    local_loaded: "Loaded {}. Its policy stays here; fill in: {}.", local_loaded_plain: "Loaded {}. Its policy stays here.",
    confirm_push: "Push {} job(s) to {}?", pushing: "Pushing…", bad_json: "The request is not JSON: {}",
    push_done: "Sent {} of {}: {} accepted (202), {} already there (200).", push_stopped: "Stopped at the first: every copy would get the same answer.",
    push_retry: "The refused ones may be pushed again in {} s; the same burst is safe.", answers: "Answers",
    push_retry_run: "The refused ones may be pushed again in {} s. The job_key has {run}: pushing again is a new run, and the accepted ones run again too.",
    run_label: "Run {} ({run} in this push).",
    already_ended: "{} of them already ran and ended: a job_key runs once on a server, while its row is in the history (history_days). To run again, put {run} in the job_key.",
    already_ran: "already ran: {}", new_run: "Push as a new run", new_run_note: "job_key is now {}: every push is a new run.",
    track_title: "This burst, as it goes", track_summary: "{} running · {} ok · {} failed · {} not seen yet",
    track_running: "running", track_ok: "ok", track_failed: "failed", track_waiting: "not seen yet",
    f_failed: "only failures", f_limit: "show", f_search: "search job_key, concurrency_key, image, id", ended_shown: "{} of {}", ended_sum: "{} lately · {} failed", ended_sum_ok: "{} lately, none failed",
    alert_failed: "job {} failed: {}", alert_more: "and {} more",
    log_live: "Live (5 s)", log_copy: "Copy", log_copied: "Copied.", log_ended_now: "The job ended: live view off.",
    fix_image: "Prepare {} on this server", fix_resume: "Resume this server",
    snap_title: "Save a snapshot of this monitor",
    snap_intro: "Everything this monitor has, in one file: the servers and their tokens, the Values, the templates and this page's preferences. On another PC: install, run shutup-and-run monitor on, and press Restore snapshot.",
    snap_password: "Password (recommended)", snap_again: "The password again",
    snap_password_note: "At least 8 characters. With it the file is sealed (AES-256-GCM): nobody opens it without the password, and there is no way to recover it. Without one, the tokens and Values are readable in the file.",
    snap_mismatch: "The two passwords differ.", snap_saved: "Snapshot saved: {}. Keep it somewhere safe, off this PC too.",
    share: "Share with its client", share_title: "Share {} with its client",
    share_intro: "One file with this server, its token and the templates bound to it, for the client's own monitor: no other server, no Values, no relays. The client can see, push and cancel there; you keep watching here. To take it back, change the server's token. On the client's PC: shutup-and-run monitor on, Restore snapshot, Merge.",
    share_needs_password: "A file that goes to someone else is sealed: give a password, and send it by another channel than the file.",
    share_saved: "Saved {}. Send the password by another channel than the file.",
    snap_clear_warn: "No password: the file carries the servers' tokens and the Values readable. Save it anyway?",
    restore_title: "Restore a snapshot", restore_meta: "Saved {} by version {}, {}.", restore_sealed: "sealed with a password", restore_plain: "in the clear",
    restore_old: "An export of an older version: servers, Values and templates.", restore_password: "The snapshot's password", restore_open: "Open",
    restore_mirror: "Mirror: this monitor becomes the snapshot; what is not in it goes", restore_merge: "Merge: add, and replace by name; the rest stays",
    restore_servers: "Servers", restore_values: "Values", restore_templates: "Templates", restore_page: "Page preferences: {}.",
    restore_legend: "+ add · ~ replace · − remove", restore_nothing: "nothing", restore_go: "Restore",
    restore_failed: "Could not open it: {}", restore_done: "Restored {}: {} server(s), {} value(s), {} template(s).", restore_confirm_remove: "This removes from this monitor: {}.\n\nRestore?",
    none_restore: "Coming from another PC? Restore the snapshot you saved there.",
    check: "Check first", check_title: "Before pushing to {}",
    check_kv: "Missing in Values: {}. The monitor refuses the burst until they are there.",
    check_down: "The server is not answering ({}): nothing would arrive.", check_paused: "Paused: every job would be refused (503 draining).",
    check_short: "Short of {}: every job would be refused until it clears.",
    check_fit: "All {} fit now: {} free slot(s) of {}.",
    check_partial: "{} of {} fit now ({} free slot(s) of {}); the other {} are refused with 429 and may be pushed again later.",
    check_none: "No free slot now ({} of {} in use): every job is refused with 429.",
    check_key: "concurrency_key {}: {} running now. The server runs max_jobs_per_key of them at once (2 unless changed); the others are refused with 429 concurrency_key_busy.",
    check_image_ready: "Image {} is ready on the server.", check_image_pulling: "Image {} is still being prepared: {}.",
    check_image_absent: "Image {} is not on the server: under pull_policy never (the server profile's default) every job is refused.",
    check_image_failed: "Preparing {} failed: {}.", check_image_unknown: "Could not ask the server about {}: {}",
    cancel_burst: "Cancel the {} not ended", cancel_key: "Cancel {}", slots_by_key: "Who holds the slots", no_key: "(no key)",
    confirm_cancel_many: "Cancel {} job(s) ({}) on {}?\n\nEach container is stopped now; each callback says launcher_kill.",
    cancelled_many: "Cancelled {} of {}.", cancel_stopped: "Stopped: {}",
    log_filter: "filter lines", log_first_error: "First error", log_errors: "{} line(s) look like errors", log_shown: "{} of {} lines",
    overview: "All servers", ov_running: "Running", ov_failed: "Failed, last ended", ov_total: "Total",
    track_done: "Done: {} ok, {} failed.", track_stats: "Took: median {}, longest {}.", track_reasons: "Why they failed: {}",
    csv: "CSV", alert_burst: "burst done: {} ok, {} failed",
    relays_title: "Internet relays", relays_intro: "The relays of internet sharing: which PCs and phones are connected now, a one-line install for a new one, and the env that sends a container's traffic out through them. Read every 15 s on the relay's port for PCs (7000), with its token.",
    relay_add: "+ Add relay", relays_docs: "How it works", relay_add_title: "Add a relay", relay_edit_title: "Edit relay {}",
    r_name: "Name", r_address: "Address for PCs (HOST:7000; with TLS, the certificate's name)", r_token: "Operator token (RELAY_ADMIN_TOKEN, or /etc/shutup-and-run/relay_admin_token; a relay without TLS may have only its one token)",
    r_tls: "TLS: the relay has a certificate (0.2.46)", r_join: "PCs' token (RELAY_TOKEN, or /etc/shutup-and-run/relay_token): goes in the private invitations; required with TLS",
    r_fp: "Certificate fingerprint, only for one Let's Encrypt did not sign (self-signed or your own authority)",
    r_proxy: "Proxy as your containers reach it", r_proxy_note: "With TLS: the certificate's name, relay.example.com:8080 (empty fills it in). Without: 172.17.0.1:8080 on the relay's own server (Docker's bridge), a VPN address elsewhere. Only used to write the env.",
    relay_cert: "certificate expires in {} day(s): is its renewal running?",
    relay_none: "No relay yet.", relay_new_pc: "+ New PC", relay_env: "Env for containers", relay_confirm_remove: "Remove relay {} from this monitor? Its token leaves this PC; the values of its PCs stay.",
    pc: "PC", pc_from: "From", pc_state: "State", pc_up: "connected {}", pc_down: "down for {}", pc_users: "containers", pc_streams: "streams", pc_busy: "refused at 140", pc_bytes: "received / sent", pc_value: "password in", pc_never: "not connected yet", pc_forget: "Forget",
    relay_sum: "{} of {} connected · {} streams · {} containers", relay_down: "Down: {}", relays_alert: "{} PC(s) down: {}",
    relay_waiting: "Waiting: {}", relay_pending: "Waiting for approval: {}", relay_flagged: "Flags: {}", relays_flag_alert: "To look at: {}", relay_suspended: "Suspended: {}", relay_suspects: "Wrong proxy logins in the last hour: {}",
    relay_public: "Public invitation", i_public_title: "Public invitation for {}", i_public_note: "Anyone who runs this line lends their internet to this relay: the PC makes its own password and shows here as waiting for approval. No container uses it until you approve it. The relay needs RELAY_PUBLIC=1. You can publish this line.",
    pc_pending: "waiting for approval", pc_approve: "Approve", pc_suspend: "Suspend", pc_resume: "Release", pc_suspended: "suspended",
    pc_confirm_approve: "Approve {}? Its password is kept in Values as {}, and containers can use it from now on.", pc_confirm_suspend: "Suspend {}? No new connection goes out through it until you release it; it stays connected, for you to look at.",
    pc_not_applied: "Kept on this monitor; the relay did not answer ({}). It is sent again when the relay answers.",
    flags: { mail_ports: "mail ports", unusual_ports: "unusual ports", many_users: "{} addresses in the last hour" }, pc_version: "version", pc_old: "before 0.2.43", pc_wait: "waiting: {}", pc_wait_until: "waiting until {}: {}",
    waits: { INTERNET_PAUSED: "paused at the PC", WORKER_PAUSED: "its worker is paused", OUTSIDE_LEND_HOURS: "outside its hours", BATTERY_LOW: "battery low", ON_BATTERY: "on battery", USER_PRESENTING: "someone presents or plays full screen", METERED_NETWORK: "metered network", INTERNET_DAILY_LIMIT: "the day's data is used", INTERNET_NOT_ON_WIFI: "not on Wi-Fi" },
    pc_confirm_forget: "Forget {} in this relay's list? Its value stays in Values.", pick_note: "Tick PCs in the order to use them: the first connected one takes each new connection.",
    i_title: "New PC for {}", i_id: "PC id (vm-1, phone-home)", i_group: "Group (PCs of one group share a password, so one login names them all)", i_group_note: "Empty: a group of its own. The password is kept in Values as INTERNET_<GROUP>.",
    i_kind: "Install on", k_windows: "Windows PC (starts at logon)", k_windows_boot: "Windows VM or a machine only for this (starts at boot, does not wait for a full screen; PowerShell as administrator)", k_android: "Android phone (Termux)", k_linux: "Linux (as root)", k_container: "A container elsewhere (AWS): proxy URL",
    i_make: "Make the line", i_copy: "Copy", i_message: "Copy a message for the client", i_once: "Shown only now: it carries the PC's password and the relay's token. Paste it on that machine (or send the message to its owner) and close this.",
    i_where: { windows: "in PowerShell, as the person who uses this PC", windows_boot: "in PowerShell as administrator", android: "in Termux (install Termux from F-Droid first)", linux: "in a terminal (it asks for sudo)" },
    i_msg: "Hello! To lend this machine's internet connection, run the line below {}. It installs shutup-and-run for internet sharing only: no task or container runs on your machine, it never reaches your own network (printers, router, other PCs), and it starts again after a restart. To see it or pause it for an hour: http://127.0.0.1:8788 on that machine; `shutup-and-run internet status` says whether it is connected. Step by step, for you or your AI assistant: https://github.com/nailtongomes/shutup-and-run/blob/main/docs/INTERNET-CLIENT.md\n\n{}\n\nThis line carries a password: do not share it.", i_reused: "Same password as the other PCs of {}, kept in {}.", i_new: "New password, kept in {}.",
    env_title: "Env for containers", env_note: "Through {} in this order. {{kv.{}}} is the password's name: the monitor puts it in when it pushes; an outside orchestrator puts its own secret there. EGRESS_PROXY_URL is read by images with a forwarder of their own, such as rpa-worker-selenium, which sends Chrome, Firefox and Java through it too.",
    env_mixed: "These PCs have different passwords ({}): a login of several needs one. Invite them in the same group.", env_unknown: "{} was not invited here: add its password to Values as {}.",
    env_copy: "Copy as JSON", env_use: "Put in the push", env_real_env: "Copy ENV with the password", env_real_json: "Copy JSON with the password", env_real_confirm: "Copy the env with the real password of {}? It is for an orchestrator of yours (Kestra, n8n, your own API): keep it there as a secret. Whoever has it sends traffic through these PCs.", env_real_copied: "Copied with the real password: keep it as your orchestrator's secret.", env_copied: "Copied.", env_used: "Put in the push's env.", env_pick: "Tick at least one PC.",
    restore_relays: "Relays",
    codes: {
      MONITOR_UNREACHABLE: "Server not answering", MONITOR_TOKEN_REJECTED: "Wrong token",
      MONITOR_BANNED: "This PC is banned on the server", MONITOR_CERT_CHANGED: "The certificate changed",
      MONITOR_SERVER_ERROR: "The server answered with an error",
      MONITOR_RELAY_UNREACHABLE: "Relay not answering", MONITOR_RELAY_REFUSED: "The relay gives no list",
    },
  },
  pt: {
    add: "+ Adicionar servidor", export: "Salvar snapshot", import: "Restaurar snapshot", docs: "Docs", web_link: "Links de clientes e acessos",
    add_title: "Adicionar servidor", edit_title: "Editar {}", save: "Salvar", cancel: "Cancelar",
    f_name: "Nome", f_url: "Endereço (https://IP:8787)", f_token: "Token (SHUTUP_AND_RUN_TOKEN do servidor)",
    f_fp: "Impressão digital do certificado (SHA-256)", read_fp: "Ler do servidor",
    fp_note: "e conferir com a que a instalação imprimiu.",
    token_keep: "Deixe vazio para manter o token salvo.", token_new: "Fica só neste PC, em monitor.json (modo 600). Não é mostrado de novo.",
    fp_read: "Lida: {}. Confira com o que a instalação do servidor imprimiu antes de salvar.",
    none: "Nenhum servidor ainda. Adicione um com endereço, token e a impressão digital do certificado.",
    first: "Lendo…", slots: "Vagas", free: "livres: {}", state: "Estado", accepting: "Aceitando",
    draining: "Pausado (draining)", load: "Carga (1 min)", cpus: "{} CPUs", memory: "Memória disponível",
    disk: "Disco livre", min_total: "mínimo {} · total {}", min: "mínimo {}", cleanup: "Última limpeza",
    never: "nunca", cleaned: "{} imagens, {} liberados", shortage: "Falta {}: {} livre, precisa de {}. Novas tarefas são recusadas até passar.",
    chart_slots: "Vagas usadas, últimos 30 min", chart_mem: "Memória disponível, últimos 30 min",
    used: "usadas", total: "total", available: "disponível", minimum: "mínimo", ago_30: "-30 min", now: "agora",
    jobs: "Tarefas rodando", no_jobs: "Nenhuma tarefa rodando.", id: "id", job_key: "job_key", ckey: "concurrency_key",
    image: "imagem", phase: "fase", running_for: "rodando há", cpu: "CPU", mem_peak: "pico de memória",
    cancel_job: "Cancelar", confirm_cancel: "Cancelar a tarefa {} ({}) em {}?\n\nO contêiner é parado agora; o callback diz launcher_kill.",
    take_control: "Assumir controle", confirm_screen: "Assumir o controle da tarefa {} em {}?\n\nA tela dela abre numa aba própria, com o seu mouse e teclado. Uma tarefa por vez: a tela de outra tarefa fecha esta.",
    screen_taken: "A tela da tarefa {} está aberta na aba dela.", screen_bar: "Controlando a tela da tarefa {} em {}.", screen_open: "Abrir de novo", screen_close: "Fechar",
    screen_closed: "Tela fechada.", screen_popup: "O navegador bloqueou a aba: abra {}",
    relay_new_server: "+ Novo servidor", relay_servers: "Servidores por ele: {}", srv_up: "{} (conectado)", srv_down: "{} (desconectado)",
    ns_title: "Novo servidor pelo relay {}", ns_id: "Nome (o id dele no relay)", ns_allow: "Imagens que pode rodar (opcional, separadas por vírgula)",
    ns_note: "Rode esta linha no servidor Linux, como root. Ele não precisa de endereço público, domínio nem porta aberta: disca para este relay, e este monitor o alcança em {}. Ele já está na sua lista, e o token dele fica guardado aqui.",
    ns_once: "Mostrada uma vez: leva o token do servidor e a senha dele no relay.", ns_make: "Gerar a linha",
    cancelled: "Tarefa {} cancelada.", images: "Imagens preparadas", no_images: "Nenhuma desde que o serviço iniciou. Prepare com POST /v1/images/pull (veja Docs).",
    prepare_failures: "Preparos que falharam: {}", refusals: "Recusas desde que o serviço iniciou", no_refusals: "Nenhuma.",
    ended: "Tarefas encerradas no histórico", averages: "Pulls: {} (média {} s) · inícios: {} (média {} s)",
    server: "Servidor", url: "Endereço", fingerprint: "Impressão digital", checked: "Última leitura", ok_at: "Última resposta",
    edit: "Editar", remove: "Remover", confirm_remove: "Remover {} deste monitor? O token sai deste PC.",
    retry: "Tentar de novo", retry_warn: "Cada tentativa errada conta para o banimento do servidor (auth_failures).",
    since: "desde {}", data_from: "Mostrando o que ele respondeu às {}.", stopped: "Este servidor não é mais lido até você trocar o token ou tentar de novo.",
    footer: "Cada servidor é lido a cada {} s. Gráficos: 30 minutos, só na memória deste processo. Lista: {}",
    local_down: "O processo do monitor não responde. O `shutup-and-run monitor` está rodando?",
    bad_file: "Esse arquivo não é um snapshot do monitor: {}",
    mode: "modo {}", profile: "perfil {}", starting: "iniciando", running: "rodando", pull: "pull {}",
    log: "Log", ended_title: "Encerradas recentes", no_ended: "Nenhuma tarefa encerrou ainda.", old_server: "Este servidor é anterior à 0.2.38: não lista as encerradas.",
    ended_at: "encerrou", duration: "durou", exit: "saída", reason: "motivo",
    log_refresh: "Atualizar", log_download: "Baixar", log_close: "Fechar", log_empty: "(nada impresso)", log_meta: "{} · {} · as últimas 200 linhas que o contêiner imprimiu",
    token_placeholder: "SEU_TOKEN", tpl_pick: "templates…", tpl_load: "Carregar", tpl_save: "Salvar como…", tpl_delete: "Excluir", tpl_name: "Nome do template:",
    tpl_saved: "Template {} salvo.", tpl_loaded: "Carregado {}.", tpl_loaded_server: "Carregado {} (feito para {}).", tpl_confirm_delete: "Excluir o template {}?",
    local_missing: "Ainda não estão em Valores: {}. Adicione antes de empurrar.",
    copy_curl: "Copiar como curl", copy_n8n: "Copiar como nó do n8n",
    copy_curl_note: "Copiado. No n8n: HTTP Request → Import cURL. O token é SEU_TOKEN: use uma credencial Header Auth (Authorization: Bearer …). {i} vira 1, {run} a hora de agora; os Valores aparecem como REPLACE_ME_NOME.",
    copy_n8n_note: "Copiado. Cole no canvas do n8n (Ctrl+V) e escolha uma credencial Header Auth (Authorization: Bearer …). {i} vira {{ $json.i }}, {run} vira {{ $execution.id }}; os Valores aparecem como REPLACE_ME_NOME; a verificação do certificado fica desligada, como para um autoassinado.",
    copy_manual: "Copie da caixa abaixo.",
    tools_title: "Ações no servidor:", image_intro: "Preparar uma imagem (POST /v1/images/pull): no perfil server uma tarefa só roda imagem preparada antes. O servidor baixa em segundo plano.",
    image_pull: "Preparar imagem", image_check: "Conferir", confirm_image: "Preparar {} em {}?", image_state: "{}: {}",
    pause: "Pausar servidor", resume: "Retomar servidor", confirm_pause: "Pausar {}? Tarefas novas são recusadas com 503 draining; as que rodam terminam.", confirm_resume: "Retomar {}? Ele volta a aceitar tarefas.",
    paused_ok: "{} está pausado.", resumed_ok: "{} voltou a aceitar tarefas.",
    kv_title: "Valores", kv_intro: "Valores com nome para pedidos e templates: escreva {{kv.NOME}} e o monitor põe o valor na hora de empurrar. Ficam neste PC, no monitor.json (modo 600), entram na exportação e não são mostrados de novo aqui.",
    kv_save: "Salvar valor", kv_saved: "{} salvo.", kv_none: "Nenhum valor ainda.", kv_confirm_remove: "Remover o valor {}?",
    notify_on: "Avisos: ligados", notify_off: "Avisos: desligados", notify_denied: "O navegador bloqueou avisos para esta página.",
    alert_disk: "Disco perto do mínimo", push_title: "Empurrar tarefas para", push_intro: "O mesmo pedido de POST /v1/jobs, enviado na quantidade escolhida, cada um uma vez. Cada {i} vira 1, 2, 3…, e {run} um valor novo a cada envio (a hora UTC). Uma job_key roda uma vez só em um servidor: enviada de novo, responde 200 com a tarefa que já rodou. Então uma job_key só com {i} torna seguro enviar a mesma rajada de novo, e uma com {run} também é uma rodada nova a cada vez. Nada fica guardado nem é reenviado sozinho: uma tarefa recusada aparece com o motivo.",
    push_request: "Pedido (JSON)", push_count: "Quantidade", push_send: "Empurrar", push_docs: "curl e Python",
    local_load: "De uma tarefa deste PC", local_pick: "escolha um contêiner gerenciado…", local_none: "Este PC não tem contêiner gerenciado.",
    local_loaded: "Carregada {}. A política fica aqui; preencha: {}.", local_loaded_plain: "Carregada {}. A política fica aqui.",
    confirm_push: "Empurrar {} tarefa(s) para {}?", pushing: "Empurrando…", bad_json: "O pedido não é JSON: {}",
    push_done: "Enviadas {} de {}: {} aceitas (202), {} já existiam (200).", push_stopped: "Parou na primeira: todas teriam a mesma resposta.",
    push_retry: "As recusadas podem ser empurradas de novo em {} s; a mesma rajada é segura.", answers: "Respostas",
    push_retry_run: "As recusadas podem ser empurradas de novo em {} s. A job_key tem {run}: empurrar de novo é uma rodada nova, e as aceitas rodam de novo também.",
    run_label: "Rodada {} ({run} neste envio).",
    already_ended: "{} delas já rodaram e terminaram: uma job_key roda uma vez só em um servidor, enquanto a linha dela está no histórico (history_days). Para rodar de novo, ponha {run} na job_key.",
    already_ran: "já rodou: {}", new_run: "Enviar como nova rodada", new_run_note: "A job_key agora é {}: cada envio é uma rodada nova.",
    track_title: "Esta rajada, acompanhando", track_summary: "{} rodando · {} ok · {} falharam · {} ainda não vistas",
    track_running: "rodando", track_ok: "ok", track_failed: "falhou", track_waiting: "ainda não vista",
    f_failed: "só falhas", f_limit: "mostrar", f_search: "buscar job_key, concurrency_key, imagem, id", ended_shown: "{} de {}", ended_sum: "{} recentes · {} com falha", ended_sum_ok: "{} recentes, nenhuma falhou",
    alert_failed: "tarefa {} falhou: {}", alert_more: "e mais {}",
    log_live: "Ao vivo (5 s)", log_copy: "Copiar", log_copied: "Copiado.", log_ended_now: "A tarefa terminou: ao vivo desligado.",
    fix_image: "Preparar {} neste servidor", fix_resume: "Retomar este servidor",
    snap_title: "Salvar um snapshot deste monitor",
    snap_intro: "Tudo o que este monitor tem, em um arquivo: os servidores e seus tokens, os Valores, os templates e as preferências desta página. Noutro PC: instale, rode shutup-and-run monitor on e clique em Restaurar snapshot.",
    snap_password: "Senha (recomendada)", snap_again: "A senha de novo",
    snap_password_note: "No mínimo 8 caracteres. Com ela o arquivo fica selado (AES-256-GCM): ninguém abre sem a senha, e não há como recuperá-la. Sem senha, os tokens e os Valores ficam legíveis no arquivo.",
    snap_mismatch: "As duas senhas são diferentes.", snap_saved: "Snapshot salvo: {}. Guarde num lugar seguro, fora deste PC também.",
    share: "Compartilhar com o cliente", share_title: "Compartilhar {} com o cliente",
    share_intro: "Um arquivo com este servidor, o token dele e os templates ligados a ele, para o monitor do próprio cliente: nenhum outro servidor, nenhum Valor, nenhum relay. O cliente acompanha, envia e cancela por lá; você continua vendo aqui. Para tirar o acesso, troque o token do servidor. No PC do cliente: shutup-and-run monitor on, Restaurar snapshot, Mesclar.",
    share_needs_password: "Um arquivo que vai para outra pessoa é selado: dê uma senha e mande-a por outro canal que não o do arquivo.",
    share_saved: "Salvo {}. Mande a senha por outro canal que não o do arquivo.",
    snap_clear_warn: "Sem senha: o arquivo traz os tokens dos servidores e os Valores legíveis. Salvar assim mesmo?",
    restore_title: "Restaurar um snapshot", restore_meta: "Salvo em {} pela versão {}, {}.", restore_sealed: "selado com senha", restore_plain: "sem senha",
    restore_old: "Uma exportação de versão anterior: servidores, Valores e templates.", restore_password: "A senha do snapshot", restore_open: "Abrir",
    restore_mirror: "Espelho: este monitor fica igual ao snapshot; o que não está nele sai", restore_merge: "Mesclar: adiciona e substitui pelo nome; o resto fica",
    restore_servers: "Servidores", restore_values: "Valores", restore_templates: "Templates", restore_page: "Preferências da página: {}.",
    restore_legend: "+ adiciona · ~ substitui · − remove", restore_nothing: "nada", restore_go: "Restaurar",
    restore_failed: "Não deu para abrir: {}", restore_done: "Restaurado {}: {} servidor(es), {} valor(es), {} template(s).", restore_confirm_remove: "Isto remove deste monitor: {}.\n\nRestaurar?",
    none_restore: "Vindo de outro PC? Restaure o snapshot que você salvou lá.",
    check: "Conferir antes", check_title: "Antes de empurrar para {}",
    check_kv: "Faltam em Valores: {}. O monitor recusa a rajada até estarem lá.",
    check_down: "O servidor não responde ({}): nada chegaria.", check_paused: "Pausado: todas as tarefas seriam recusadas (503 draining).",
    check_short: "Falta {}: todas as tarefas seriam recusadas até passar.",
    check_fit: "Cabem as {} agora: {} vaga(s) livre(s) de {}.",
    check_partial: "Cabem {} de {} agora ({} vaga(s) livre(s) de {}); as outras {} são recusadas com 429 e podem ser empurradas de novo depois.",
    check_none: "Nenhuma vaga livre agora ({} de {} em uso): todas são recusadas com 429.",
    check_key: "concurrency_key {}: {} rodando agora. O servidor roda max_jobs_per_key delas ao mesmo tempo (2, se não foi mudado); as outras são recusadas com 429 concurrency_key_busy.",
    check_image_ready: "A imagem {} está pronta no servidor.", check_image_pulling: "A imagem {} ainda está sendo preparada: {}.",
    check_image_absent: "A imagem {} não está no servidor: com pull_policy never (o padrão do perfil server) todas as tarefas são recusadas.",
    check_image_failed: "O preparo de {} falhou: {}.", check_image_unknown: "Não deu para perguntar ao servidor sobre {}: {}",
    cancel_burst: "Cancelar as {} não encerradas", cancel_key: "Cancelar {}", slots_by_key: "Quem ocupa as vagas", no_key: "(sem chave)",
    confirm_cancel_many: "Cancelar {} tarefa(s) ({}) em {}?\n\nCada contêiner é parado agora; cada callback diz launcher_kill.",
    cancelled_many: "Canceladas {} de {}.", cancel_stopped: "Parou: {}",
    log_filter: "filtrar linhas", log_first_error: "Primeiro erro", log_errors: "{} linha(s) parecem erro", log_shown: "{} de {} linhas",
    overview: "Todos os servidores", ov_running: "Rodando", ov_failed: "Falhas, últimas encerradas", ov_total: "Total",
    track_done: "Terminou: {} ok, {} falharam.", track_stats: "Duração: mediana {}, a mais longa {}.", track_reasons: "Por que falharam: {}",
    csv: "CSV", alert_burst: "rajada terminou: {} ok, {} falharam",
    relays_title: "Relays de internet", relays_intro: "Os relays do empréstimo de internet: quais PCs e celulares estão conectados agora, a instalação de um novo em uma linha e o env que faz o tráfego de um contêiner sair por eles. Lido a cada 15 s na porta dos PCs do relay (7000), com o token dele.",
    relay_add: "+ Adicionar relay", relays_docs: "Como funciona", relay_add_title: "Adicionar relay", relay_edit_title: "Editar relay {}",
    r_name: "Nome", r_address: "Endereço para os PCs (HOST:7000; com TLS, o nome do certificado)", r_token: "Token do operador (RELAY_ADMIN_TOKEN, ou /etc/shutup-and-run/relay_admin_token; um relay sem TLS pode ter só o seu token único)",
    r_tls: "TLS: o relay tem certificado (0.2.46)", r_join: "Token dos PCs (RELAY_TOKEN, ou /etc/shutup-and-run/relay_token): vai nos convites privados; obrigatório com TLS",
    r_fp: "Impressão digital do certificado, só para um que o Let's Encrypt não assinou (autoassinado ou de uma autoridade sua)",
    r_proxy: "Proxy como seus contêineres o alcançam", r_proxy_note: "Com TLS: o nome do certificado, relay.example.com:8080 (vazio preenche). Sem: 172.17.0.1:8080 no próprio servidor do relay (bridge do Docker), um endereço de VPN em outro lugar. Só serve para escrever o env.",
    relay_cert: "o certificado vence em {} dia(s): a renovação está rodando?",
    relay_none: "Nenhum relay ainda.", relay_new_pc: "+ Novo PC", relay_env: "Env para contêineres", relay_confirm_remove: "Remover o relay {} deste monitor? O token sai deste PC; os valores dos PCs ficam.",
    pc: "PC", pc_from: "Origem", pc_state: "Situação", pc_up: "conectado há {}", pc_down: "fora há {}", pc_users: "contêineres", pc_streams: "conexões", pc_busy: "recusadas em 140", pc_bytes: "recebidos / enviados", pc_value: "senha em", pc_never: "ainda não conectou", pc_forget: "Esquecer",
    relay_sum: "{} de {} conectados · {} conexões · {} contêineres", relay_down: "Fora: {}", relays_alert: "{} PC(s) fora: {}",
    relay_waiting: "Em espera: {}", relay_pending: "Aguardando aprovação: {}", relay_flagged: "Alertas: {}", relays_flag_alert: "Para analisar: {}", relay_suspended: "Suspensos: {}", relay_suspects: "Logins errados no proxy na última hora: {}",
    relay_public: "Convite público", i_public_title: "Convite público de {}", i_public_note: "Quem rodar esta linha empresta a internet a este relay: o PC cria a própria senha e aparece aqui aguardando aprovação. Nenhum contêiner o usa até você aprovar. O relay precisa de RELAY_PUBLIC=1. Esta linha pode ser publicada.",
    pc_pending: "aguardando aprovação", pc_approve: "Aprovar", pc_suspend: "Suspender", pc_resume: "Liberar", pc_suspended: "suspenso",
    pc_confirm_approve: "Aprovar {}? A senha dele fica em Valores como {}, e os contêineres podem usá-lo a partir de agora.", pc_confirm_suspend: "Suspender {}? Nenhuma conexão nova sai por ele até você liberar; ele continua conectado, para você analisar.",
    pc_not_applied: "Guardado neste monitor; o relay não respondeu ({}). Ele é enviado de novo quando o relay responder.",
    flags: { mail_ports: "portas de e-mail", unusual_ports: "portas incomuns", many_users: "{} endereços na última hora" }, pc_version: "versão", pc_old: "anterior à 0.2.43", pc_wait: "em espera: {}", pc_wait_until: "em espera até {}: {}",
    waits: { INTERNET_PAUSED: "pausado no PC", WORKER_PAUSED: "o worker dele está pausado", OUTSIDE_LEND_HOURS: "fora do horário", BATTERY_LOW: "bateria baixa", ON_BATTERY: "na bateria", USER_PRESENTING: "alguém apresentando ou em tela cheia", METERED_NETWORK: "rede limitada", INTERNET_DAILY_LIMIT: "dados do dia usados", INTERNET_NOT_ON_WIFI: "fora do Wi-Fi" },
    pc_confirm_forget: "Esquecer {} na lista deste relay? O valor continua em Valores.", pick_note: "Marque os PCs na ordem de uso: o primeiro conectado leva cada conexão nova.",
    i_title: "Novo PC para {}", i_id: "Id do PC (vm-1, celular-casa)", i_group: "Grupo (PCs de um grupo têm a mesma senha, então um login nomeia todos)", i_group_note: "Vazio: um grupo só dele. A senha fica em Valores como INTERNET_<GRUPO>.",
    i_kind: "Instalar em", k_windows: "PC Windows (inicia no logon)", k_windows_boot: "VM Windows ou máquina só para isso (inicia no boot, não espera tela cheia; PowerShell como administrador)", k_android: "Celular Android (Termux)", k_linux: "Linux (como root)", k_container: "Um contêiner em outro lugar (AWS): URL do proxy",
    i_make: "Gerar a linha", i_copy: "Copiar", i_message: "Copiar mensagem para o cliente", i_once: "Mostrada só agora: leva a senha do PC e o token do relay. Cole nessa máquina (ou mande a mensagem ao dono dela) e feche isto.",
    i_where: { windows: "no PowerShell, com o usuário que usa este PC", windows_boot: "no PowerShell como administrador", android: "no Termux (instale o Termux pelo F-Droid antes)", linux: "num terminal (ele pede sudo)" },
    i_msg: "Olá! Para emprestar a internet desta máquina, rode a linha abaixo {}. Ela instala o shutup-and-run só para compartilhar a internet: nenhuma tarefa ou contêiner roda na sua máquina, ele nunca acessa a sua rede (impressoras, roteador, outros PCs) e volta sozinho depois de reiniciar. Para ver ou pausar por 1 hora: http://127.0.0.1:8788 nessa máquina; `shutup-and-run internet status` diz se está conectado. Passo a passo, para você ou o seu assistente de IA: https://github.com/nailtongomes/shutup-and-run/blob/main/docs/INTERNET-CLIENTE.pt-BR.md\n\n{}\n\nEssa linha leva uma senha: não a compartilhe.", i_reused: "Mesma senha dos outros PCs de {}, guardada em {}.", i_new: "Senha nova, guardada em {}.",
    env_title: "Env para contêineres", env_note: "Por {} nesta ordem. {{kv.{}}} é o nome da senha: o monitor põe o valor ao empurrar; um orquestrador de fora põe o próprio segredo ali. EGRESS_PROXY_URL é lida por imagens com um repassador próprio, como a rpa-worker-selenium, que faz o Chrome, o Firefox e o Java saírem por ela também.",
    env_mixed: "Estes PCs têm senhas diferentes ({}): um login de vários precisa de uma só. Convide-os no mesmo grupo.", env_unknown: "{} não foi convidado aqui: adicione a senha dele em Valores como {}.",
    env_copy: "Copiar como JSON", env_use: "Pôr no envio", env_real_env: "Copiar ENV com a senha", env_real_json: "Copiar JSON com a senha", env_real_confirm: "Copiar o env com a senha real de {}? É para um orquestrador seu (Kestra, n8n, sua própria API): guarde-o lá como segredo. Quem tiver o env manda tráfego por estes PCs.", env_real_copied: "Copiado com a senha real: guarde-o como segredo do orquestrador.", env_copied: "Copiado.", env_used: "Posto no env do envio.", env_pick: "Marque pelo menos um PC.",
    restore_relays: "Relays",
    codes: {
      MONITOR_UNREACHABLE: "Servidor sem resposta", MONITOR_TOKEN_REJECTED: "Token errado",
      MONITOR_BANNED: "Este PC está banido no servidor", MONITOR_CERT_CHANGED: "O certificado mudou",
      MONITOR_SERVER_ERROR: "O servidor respondeu com erro",
      MONITOR_RELAY_UNREACHABLE: "Relay não responde", MONITOR_RELAY_REFUSED: "O relay não dá a lista",
    },
  },
}[LANG];

const $ = (id) => document.getElementById(id);
const field = (name) => $("server-form").elements.namedItem(name);
const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const fmt = (text, ...args) => { let i = 0; return text.replace(/\{\}/g, () => String(args[i++] ?? "")); };
function bytes(n) {
  if (n == null || isNaN(n)) return "–";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0; let v = Number(n);
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++; }
  return (i >= 3 ? v.toFixed(1) : Math.round(v)) + " " + units[i];
}
function span(secs) {
  secs = Math.max(0, Math.round(secs));
  const h = Math.floor(secs / 3600), m = Math.floor((secs % 3600) / 60), s = secs % 60;
  if (h) return `${h}h ${String(m).padStart(2, "0")}m`;
  if (m) return `${m}m ${String(s).padStart(2, "0")}s`;
  return `${s}s`;
}
const clock = (unix) => new Date(unix * 1000).toLocaleTimeString(LANG === "pt" ? "pt-BR" : "en", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const when = (unix) => new Date(unix * 1000).toLocaleString(LANG === "pt" ? "pt-BR" : "en");
function download(blob, name) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  document.body.appendChild(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}
// Rows as CSV, for a spreadsheet. A text that starts like a formula gets a
// quote first, so opening the file runs nothing.
function csv(rows, cols) {
  const cell = (v) => {
    if (v == null) return "";
    let t = String(v);
    if (typeof v === "string" && /^[=+\-@\t\r]/.test(t)) t = "'" + t;
    return /[",\r\n;]/.test(t) ? `"${t.replace(/"/g, '""')}"` : t;
  };
  return [cols.join(","), ...rows.map((r) => cols.map((c) => cell(r[c])).join(","))].join("\r\n") + "\r\n";
}
const iso = (unix) => (unix ? new Date(unix * 1000).toISOString() : null);

let state = null;
let selected = store.get("monitor.selected");
let editing = null;

async function call(path, body) {
  const options = body === undefined ? { method: "POST" } : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) };
  let response;
  try { response = await fetch(path, options); } catch (_) { return { ok: false, data: { error: T.local_down } }; }
  const text = await response.text();
  let data;
  try { data = JSON.parse(text); } catch (_) { data = { error: text || String(response.status) }; }
  return { ok: response.ok && data.ok !== false, data, response, text };
}

// One job's screen at a time, in one tab of its own: taking another job's
// screen reuses that tab, and the monitor ends the connection before.
async function takeScreen(server, id, el) {
  const tab = window.open("about:blank", "shutup-and-run-screen");
  if (tab) tab.opener = null;
  el.disabled = true;
  const r = await call("/api/screen", { name: server, id });
  el.disabled = false;
  if (r.ok) {
    if (tab) tab.location.href = r.data.url;
    flash(tab ? fmt(T.screen_taken, String(id).slice(0, 12)) : fmt(T.screen_popup, r.data.url), tab ? "ok" : "warn");
  } else {
    if (tab) tab.close();
    flash([r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad");
  }
  refresh();
}

function flash(text, cls) {
  const el = $("flash");
  el.textContent = text;
  el.className = "flash " + (cls || "");
  el.hidden = !text;
}

async function refresh() {
  try {
    const response = await fetch("/api/state?lang=" + LANG, { cache: "no-store" });
    state = await response.json();
    if ($("flash").textContent === T.local_down) flash("");
  } catch (_) {
    flash(T.local_down, "bad");
  }
  render();
  if (state) fetchExtra();
}

function level(s) {
  if (s.code) return "bad";
  if (!s.health) return "";
  if (s.health.draining || (s.health.machine && s.health.machine.shortage)) return "warn";
  return "ok";
}

function render() {
  if (!state) return;
  const sc = state.screen;
  $("screen-bar").hidden = !sc;
  $("screen-bar").innerHTML = sc ? `${esc(fmt(T.screen_bar, String(sc.id).slice(0, 12), sc.name))}
    <button type="button" class="small" data-screen-open="1">${esc(T.screen_open)}</button>
    <button type="button" class="small danger" data-screen-close="1">${esc(T.screen_close)}</button>` : "";
  const servers = state.servers || [];
  if (!servers.some((s) => s.name === selected)) selected = servers.length ? servers[0].name : null;
  $("servers").innerHTML = servers.map((s) => {
    const h = s.health;
    const line = s.code ? esc(T.codes[s.code] || s.code) : h ? esc(`${h.slots_used}/${h.slots_total} ${T.slots.toLowerCase()}`) : esc(T.first);
    const age = s.checked_at ? esc(span(state.now - s.checked_at)) : "";
    return `<button type="button" class="chip${s.name === selected ? " selected" : ""}" data-select="${esc(s.name)}">
      <span class="name"><span class="dot ${level(s)}"></span>${esc(s.name)}</span>
      <span class="small ${s.code ? "bad" : "muted"}">${line}</span>
      <span class="small muted">${age}</span></button>`;
  }).join("");
  $("overview").innerHTML = overview(servers);
  $("overview").hidden = servers.length < 2;
  const s = servers.find((x) => x.name === selected);
  $("detail").innerHTML = s ? detail(s) : `<div class="card empty"><p class="muted">${esc(T.none)}</p>
    <div class="row center"><button type="button" class="primary" data-add="">${esc(T.add)}</button>
    <button type="button" data-restore="">${esc(T.import)}</button></div><p class="muted small">${esc(T.none_restore)}</p></div>`;
  const read = !!(s && s.health);
  $("detail-more").innerHTML = read ? `<div class="cols">${imagesCard(s)}${countsCard(s)}${serverCard(s)}</div>` : "";
  $("ended-card").hidden = !read;
  if (read) renderEnded(s);
  $("footer").textContent = fmt(T.footer, state.poll_secs, state.file);
  $("push-card").hidden = !s;
  $("push-target").textContent = s ? s.name : "";
  $("tools-card").hidden = !s;
  $("tools-target").textContent = s ? s.name : "";
  renderKv();
  renderRelays();
  renderTemplates();
  updateTrack();
  alerts();
}

// One line per server, when there is more than one.
function overview(servers) {
  if (servers.length < 2) return "";
  let used = 0, total = 0, running = 0;
  const rows = servers.map((s) => {
    const h = s.health || {}, m = h.machine || {};
    const jobs = ((s.jobs && s.jobs.jobs) || []).length;
    const ended = (s.ended && s.ended.jobs) || [];
    const bad = ended.filter(isBad).length;
    if (s.health) { used += h.slots_used || 0; total += h.slots_total || 0; running += jobs; }
    const st = s.code ? T.codes[s.code] || s.code : !s.health ? T.first : h.draining ? T.draining : T.accepting;
    return `<tr><td><button type="button" class="link" data-select="${esc(s.name)}"><span class="dot ${level(s)}"></span>${esc(s.name)}</button></td>
      <td class="${s.code ? "bad" : h.draining ? "warn" : ""}">${esc(st)}</td>
      <td>${s.health ? esc(`${h.slots_used}/${h.slots_total}`) : "–"}</td><td>${s.health ? esc(jobs) : "–"}</td>
      <td class="${bad ? "warn" : ""}">${s.ended ? esc(`${bad}/${ended.length}`) : "–"}</td>
      <td>${esc(bytes(m.memory_available_bytes))}</td><td>${esc(bytes(m.disk_free_bytes))}</td></tr>`;
  }).join("");
  return `<h2>${esc(T.overview)}</h2><div class="table-wrap"><table><thead><tr><th>${esc(T.server)}</th><th>${esc(T.state)}</th>
    <th>${esc(T.slots)}</th><th>${esc(T.ov_running)}</th><th>${esc(T.ov_failed)}</th><th>${esc(T.memory)}</th><th>${esc(T.disk)}</th></tr></thead>
    <tbody>${rows}<tr class="total"><td>${esc(T.ov_total)}</td><td></td><td>${esc(`${used}/${total}`)}</td><td>${esc(running)}</td><td></td><td></td><td></td></tr></tbody></table></div>`;
}

function detail(s) {
  let out = "";
  if (s.code) {
    out += `<div class="card banner"><h2 class="bad">${esc(T.codes[s.code] || s.code)}</h2>`;
    if (s.failing_since) out += `<p class="muted">${esc(fmt(T.since, when(s.failing_since)))}${s.ok_at ? " · " + esc(fmt(T.data_from, clock(s.ok_at))) : ""}</p>`;
    if (s.detail) out += `<p><code>${esc(s.detail)}</code></p>`;
    if (s.hint) out += `<p>${esc(s.hint)}</p>`;
    if (s.stopped) {
      out += `<p class="warn">${esc(T.stopped)}</p><div class="row">
        <button type="button" data-edit="${esc(s.name)}">${esc(T.edit)}</button>
        <button type="button" data-retry="${esc(s.name)}">${esc(T.retry)}</button>
        <span class="small muted">${esc(T.retry_warn)}</span></div>`;
    }
    out += `</div>`;
  }
  const h = s.health;
  if (!h) return out + (s.code ? "" : `<div class="card empty muted">${esc(T.first)}</div>`) + serverCard(s);
  const m = h.machine || {};
  if (m.shortage) {
    const sh = m.shortage;
    out += `<div class="card banner warn">${esc(fmt(T.shortage, sh.resource, bytes(sh.free_bytes), bytes(sh.needed_bytes)))}</div>`;
  }
  out += `<div class="tiles">`;
  out += tile(T.slots, `${h.slots_used}/${h.slots_total}`, fmt(T.free, h.slots_free), bar(h.slots_used, h.slots_total, null, h.slots_free === 0 ? "warn" : "ok"));
  out += tile(T.state, h.draining ? T.draining : T.accepting, `${fmt(T.profile, m.profile ?? "–")} · ${fmt(T.mode, h.mode ?? "–")}`, "", h.draining ? "warn" : "ok");
  out += tile(T.load, m.load1 != null ? Number(m.load1).toFixed(2) : "–", fmt(T.cpus, m.cpus ?? "–"), "", m.load1 > m.cpus ? "warn" : "");
  const memLow = m.min_free_memory_bytes && m.memory_available_bytes < m.min_free_memory_bytes;
  out += tile(T.memory, bytes(m.memory_available_bytes), fmt(T.min_total, bytes(m.min_free_memory_bytes), bytes(m.memory_total_bytes)),
    bar(m.memory_available_bytes, m.memory_total_bytes, m.min_free_memory_bytes, memLow ? "bad" : "ok"), memLow ? "bad" : "");
  const diskLow = m.min_free_disk_bytes && m.disk_free_bytes < m.min_free_disk_bytes;
  const diskNear = m.min_free_disk_bytes && m.disk_free_bytes < 2 * m.min_free_disk_bytes;
  out += tile(T.disk, bytes(m.disk_free_bytes), fmt(T.min, bytes(m.min_free_disk_bytes)), "", diskLow ? "bad" : diskNear ? "warn" : "");
  const c = m.last_cleanup;
  out += tile(T.cleanup, c ? span(state.now - c.at) : T.never, c ? fmt(T.cleaned, c.images, bytes(c.freed_bytes)) : "");
  out += `</div>`;
  out += `<div class="charts">${chartSlots(s)}${chartMemory(s)}</div>`;
  out += jobsCard(s);
  return out;
}

function tile(label, value, sub, extra, cls) {
  return `<div class="tile"><div class="label">${esc(label)}</div><div class="value ${cls || ""}">${esc(value)}</div><div class="sub">${esc(sub || "")}</div>${extra || ""}</div>`;
}

// A bar drawn by hand: a share of the whole, and the minimum as a tick.
function bar(part, whole, min, cls) {
  if (!whole) return "";
  const w = Math.max(0, Math.min(100, (part / whole) * 100));
  const tick = min ? Math.max(0, Math.min(100, (min / whole) * 100)) : null;
  const color = cls === "bad" ? "var(--bad)" : cls === "warn" ? "var(--warn)" : "var(--ok)";
  return `<svg class="bar" viewBox="0 0 100 6" preserveAspectRatio="none" aria-hidden="true">
    <rect width="100" height="6" rx="3" fill="var(--line)"/><rect width="${w.toFixed(2)}" height="6" rx="3" fill="${color}"/>
    ${tick != null ? `<rect x="${(tick - 0.4).toFixed(2)}" width="0.8" height="6" fill="var(--limit)"/>` : ""}</svg>`;
}

// One line over the last 30 minutes, broken where the server did not answer.
const W = 600, H = 150, PAD = { l: 66, r: 8, t: 8, b: 20 };
function lineChart(points, value, top, limit, color, label) {
  const end = state.now, start = end - state.history_secs;
  const x = (at) => PAD.l + ((at - start) / (end - start)) * (W - PAD.l - PAD.r);
  const y = (v) => H - PAD.b - (top ? Math.min(v, top) / top : 0) * (H - PAD.t - PAD.b);
  let d = "", last = null;
  for (const p of points) {
    const gap = last && p.at - last.at > state.poll_secs * 3;
    d += `${!last || gap ? "M" : "L"}${x(p.at).toFixed(1)},${y(value(p)).toFixed(1)} `;
    last = p;
  }
  const grid = [0, 0.5, 1].map((f) => {
    const gy = y(top * f);
    return `<line x1="${PAD.l}" x2="${W - PAD.r}" y1="${gy}" y2="${gy}" stroke="var(--line)"/>
      <text x="${PAD.l - 6}" y="${gy + 4}" text-anchor="end" font-size="11" fill="var(--muted)">${esc(label(top * f))}</text>`;
  }).join("");
  const lim = limit ? `<line x1="${PAD.l}" x2="${W - PAD.r}" y1="${y(limit)}" y2="${y(limit)}" stroke="var(--limit)" stroke-dasharray="4 3"/>` : "";
  const dot = last ? `<circle cx="${x(last.at).toFixed(1)}" cy="${y(value(last)).toFixed(1)}" r="3" fill="${color}"/>` : "";
  return `<svg viewBox="0 0 ${W} ${H}" role="img">${grid}${lim}
    <path d="${d}" fill="none" stroke="${color}" stroke-width="2" stroke-linejoin="round"/>${dot}
    <text x="${PAD.l}" y="${H - 4}" font-size="11" fill="var(--muted)">${esc(T.ago_30)}</text>
    <text x="${W - PAD.r}" y="${H - 4}" font-size="11" text-anchor="end" fill="var(--muted)">${esc(T.now)}</text></svg>`;
}

function chartSlots(s) {
  const total = Math.max(1, ...s.history.map((p) => p.slots_total));
  return `<div class="card chart"><h3>${esc(T.chart_slots)}</h3>
    ${lineChart(s.history, (p) => p.slots_used, total, total, "var(--chart1)", (v) => String(Math.round(v)))}
    <div class="legend"><span><span class="swatch s1"></span>${esc(T.used)}</span><span><span class="swatch sl"></span>${esc(T.total)}</span></div></div>`;
}

function chartMemory(s) {
  const total = Math.max(1, ...s.history.map((p) => p.memory_total));
  const min = s.history.length ? s.history[s.history.length - 1].min_free_memory : 0;
  return `<div class="card chart"><h3>${esc(T.chart_mem)}</h3>
    ${lineChart(s.history, (p) => p.memory_available, total, min, "var(--chart2)", (v) => bytes(v))}
    <div class="legend"><span><span class="swatch s2"></span>${esc(T.available)}</span><span><span class="swatch sl"></span>${esc(T.minimum)}</span></div></div>`;
}

function jobsCard(s) {
  const jobs = (s.jobs && s.jobs.jobs) || [];
  let out = `<div class="card"><h2>${esc(T.jobs)} <span class="muted">${jobs.length}</span></h2>`;
  if (!jobs.length) return out + `<p class="muted">${esc(T.no_jobs)}</p></div>`;
  const byKey = {};
  for (const j of jobs) byKey[j.concurrency_key ?? ""] = (byKey[j.concurrency_key ?? ""] || 0) + 1;
  out += `<div class="row small keys"><span class="muted">${esc(T.slots_by_key)}:</span>${Object.entries(byKey).sort((a, b) => b[1] - a[1])
    .map(([k, n]) => `<span class="tag"><span class="mono">${esc(k || T.no_key)}</span> <b>${esc(n)}</b>
      <button type="button" class="small danger" data-cancel-key="${esc(k)}">${esc(fmt(T.cancel_key, n))}</button></span>`).join("")}</div>`;
  out += `<div class="table-wrap"><table><thead><tr>
    <th>${esc(T.id)}</th><th>${esc(T.job_key)}</th><th>${esc(T.ckey)}</th><th>${esc(T.image)}</th>
    <th>${esc(T.phase)}</th><th>${esc(T.running_for)}</th><th>${esc(T.cpu)}</th><th>${esc(T.mem_peak)}</th><th></th></tr></thead><tbody>`;
  for (const j of jobs) {
    let phase = j.phase === "starting" ? T.starting : j.phase === "running" ? T.running : j.phase;
    if (j.pull_total_bytes) phase += " · " + fmt(T.pull, `${Math.round((100 * (j.pull_done_bytes || 0)) / j.pull_total_bytes)}%`);
    out += `<tr><td class="mono" title="${esc(j.id)}">${esc(String(j.id).slice(0, 12))}</td>
      <td class="mono">${esc(j.job_key ?? "–")}</td><td class="mono">${esc(j.concurrency_key ?? "–")}</td>
      <td class="mono">${esc(j.image)}</td><td>${esc(phase)}</td>
      <td>${j.started_at ? esc(span(state.now - j.started_at)) : "–"}</td>
      <td>${j.cpu_ms != null ? esc((j.cpu_ms / 1000).toFixed(1) + " s") : "–"}</td>
      <td>${esc(bytes(j.memory_peak_bytes))}</td>
      <td><button type="button" class="small" data-log="${esc(j.id)}">${esc(T.log)}</button>
        ${state.web && !state.web_screen ? "" : `<button type="button" class="small" data-screen="${esc(j.id)}">${esc(T.take_control)}</button>`}
        <button type="button" class="small danger" data-cancel="${esc(j.id)}" data-key="${esc(j.job_key ?? "")}">${esc(T.cancel_job)}</button></td></tr>`;
  }
  return out + `</tbody></table></div></div>`;
}

// ---- ended jobs: the polled 20, or more on request; filtered here

const isBad = (j) => j.reason !== "exited" || j.exit_code !== 0;
const outcome = (j) => [j.reason ?? "–", j.oom_killed ? "OOM" : null, j.exit_code != null ? `${T.exit} ${j.exit_code}` : null].filter(Boolean).join(" · ");
const endedPrefs = { failed: store.get("monitor.ended.failed") === "1", limit: Number(store.get("monitor.ended.limit")) || 20, search: "" };
if (![20, 100, 500].includes(endedPrefs.limit)) endedPrefs.limit = 20;

// More of a server's ended jobs than the polling keeps: for the card when
// the person asks for 100 or 500, and to follow a burst. At most one call
// per server per round of polling.
const extra = {};
const fetching = {};
let endedShown = { server: null, jobs: [] };
function endedNeed(name) {
  let need = name === selected && endedPrefs.limit > 20 ? endedPrefs.limit : 0;
  if (track && track.server === name && trackOpen()) need = Math.max(need, Math.min(500, track.jobs.length + 50));
  return need;
}
async function fetchExtra() {
  for (const s of state.servers || []) {
    const need = endedNeed(s.name);
    const x = extra[s.name];
    if (!need || !s.ended || s.code || fetching[s.name]) continue;
    if (x && x.limit >= need && state.now - x.at < state.poll_secs) continue;
    fetching[s.name] = true;
    const r = await call("/api/ended", { name: s.name, limit: need });
    fetching[s.name] = false;
    if (r.ok && r.data.answer && Array.isArray(r.data.answer.jobs)) {
      extra[s.name] = { limit: need, at: state.now, jobs: r.data.answer.jobs };
      render();
    }
  }
}

function endedRows(s) {
  if (!s.ended) return null;
  const x = extra[s.name];
  if (endedPrefs.limit > 20 && x && x.limit >= endedPrefs.limit) return x.jobs.slice(0, endedPrefs.limit);
  return s.ended.jobs || [];
}

function renderEnded(s) {
  const all = endedRows(s);
  // Closed, the card is one line: how many ended and how many failed.
  const failed = (all || []).filter(isBad).length;
  $("ended-summary").textContent = all === null ? "" : fmt(failed ? T.ended_sum : T.ended_sum_ok, all.length, failed);
  $("ended-summary").className = `small ${failed ? "bad" : "muted"}`;
  if (all === null) { $("ended-count").textContent = ""; $("ended-table").innerHTML = `<p class="muted small">${esc(T.old_server)}</p>`; return; }
  const q = endedPrefs.search.trim().toLowerCase();
  const jobs = all.filter((j) => (!endedPrefs.failed || isBad(j))
    && (!q || [j.id, j.job_key, j.concurrency_key, j.image].some((v) => v != null && String(v).toLowerCase().includes(q))));
  endedShown = { server: s.name, jobs };
  $("ended-count").textContent = fmt(T.ended_shown, jobs.length, all.length);
  if (!jobs.length) { $("ended-table").innerHTML = `<p class="muted">${esc(all.length ? "–" : T.no_ended)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr>
    <th>${esc(T.id)}</th><th>${esc(T.job_key)}</th><th>${esc(T.ckey)}</th><th>${esc(T.image)}</th>
    <th>${esc(T.reason)}</th><th>${esc(T.exit)}</th><th>${esc(T.ended_at)}</th><th>${esc(T.duration)}</th><th>${esc(T.cpu)}</th><th>${esc(T.mem_peak)}</th><th></th></tr></thead><tbody>`;
  for (const j of jobs) {
    out += `<tr><td class="mono" title="${esc(j.id)}">${esc(String(j.id).slice(0, 12))}</td>
      <td class="mono">${esc(j.job_key ?? "–")}</td><td class="mono">${esc(j.concurrency_key ?? "–")}</td>
      <td class="mono">${esc(j.image)}</td><td class="${isBad(j) ? "warn" : "ok"}">${esc(j.reason ?? "–")}${j.oom_killed ? " (OOM)" : ""}</td>
      <td class="${j.exit_code === 0 ? "" : "warn"}">${esc(j.exit_code ?? "–")}</td>
      <td>${j.ended_at ? esc(clock(j.ended_at)) : "–"}</td><td>${j.duration_secs != null ? esc(span(j.duration_secs)) : "–"}</td>
      <td>${j.cpu_ms != null ? esc((j.cpu_ms / 1000).toFixed(1) + " s") : "–"}</td><td>${esc(bytes(j.memory_peak_bytes))}</td>
      <td><button type="button" class="small" data-log="${esc(j.id)}">${esc(T.log)}</button></td></tr>`;
  }
  $("ended-table").innerHTML = out + `</tbody></table></div>`;
}

function endedChanged() {
  store.set("monitor.ended.failed", endedPrefs.failed ? "1" : "0");
  store.set("monitor.ended.limit", String(endedPrefs.limit));
  const s = state && (state.servers || []).find((x) => x.name === selected);
  if (s && s.health) renderEnded(s);
  if (state) fetchExtra();
}
// Closed by default: the home page is the servers and what runs now.
$("ended-card").open = store.get("monitor.ended.open") === "1";
$("ended-card").addEventListener("toggle", (e) => store.set("monitor.ended.open", e.target.open ? "1" : "0"));
$("ended-failed").addEventListener("change", (e) => { endedPrefs.failed = e.target.checked; endedChanged(); });
$("ended-search").addEventListener("input", (e) => { endedPrefs.search = e.target.value; endedChanged(); });
$("ended-limit").addEventListener("change", (e) => { endedPrefs.limit = Number(e.target.value) || 20; endedChanged(); });

function imagesCard(s) {
  const m = s.metrics || {};
  const images = Object.entries(m.images || {}).sort((a, b) => b[1] - a[1]);
  let out = `<div class="card"><h2>${esc(T.images)}</h2>`;
  if (!images.length) out += `<p class="muted small">${esc(T.no_images)}</p>`;
  else out += `<table><tbody>${images.map(([image, at]) => `<tr><td class="mono">${esc(image)}</td><td class="muted">${esc(when(at))}</td></tr>`).join("")}</tbody></table>`;
  if (m.prepare_failures) out += `<p class="bad small">${esc(fmt(T.prepare_failures, m.prepare_failures))}</p>`;
  return out + `</div>`;
}

function countsCard(s) {
  const m = s.metrics || {};
  const list = (obj) => {
    const rows = Object.entries(obj || {}).filter(([, n]) => n > 0).sort((a, b) => b[1] - a[1]);
    return rows.length ? `<table><tbody>${rows.map(([k, n]) => `<tr><td class="mono">${esc(k)}</td><td>${esc(n)}</td></tr>`).join("")}</tbody></table>` : `<p class="muted small">${esc(T.no_refusals)}</p>`;
  };
  const avg = (sum, n) => (n ? (sum / n).toFixed(1) : "–");
  return `<div class="card"><h2>${esc(T.refusals)}</h2>${list(m.refusals)}
    <h2>${esc(T.ended)}</h2>${list(m.ended)}
    <p class="muted small">${esc(fmt(T.averages, m.pulls ?? 0, avg(m.pull_secs, m.pulls), m.starts ?? 0, avg(m.start_secs, m.starts)))}</p></div>`;
}

function serverCard(s) {
  return `<div class="card"><h2>${esc(T.server)}</h2><dl class="kv">
    <dt>${esc(T.url)}</dt><dd class="mono">${esc(s.url)}</dd>
    ${s.fingerprint ? `<dt>${esc(T.fingerprint)}</dt><dd class="mono">${esc(s.fingerprint)}</dd>` : ""}
    <dt>${esc(T.checked)}</dt><dd>${s.checked_at ? esc(clock(s.checked_at)) : "–"}</dd>
    <dt>${esc(T.ok_at)}</dt><dd>${s.ok_at ? esc(clock(s.ok_at)) : "–"}</dd></dl>
    <div class="row"><button type="button" data-edit="${esc(s.name)}">${esc(T.edit)}</button>
    <button type="button" data-share="${esc(s.name)}">${esc(T.share)}</button>
    ${s.health ? `<button type="button" data-drain="${s.health.draining ? "false" : "true"}">${esc(s.health.draining ? T.resume : T.pause)}</button>` : ""}
    <button type="button" class="danger" data-remove="${esc(s.name)}">${esc(T.remove)}</button></div></div>`;
}

// ---- actions

document.addEventListener("click", async (event) => {
  const el = event.target.closest("button");
  if (!el) return;
  const d = el.dataset;
  if (d.select) {
    selected = d.select; store.set("monitor.selected", selected); render();
  } else if (d.cancel) {
    if (!confirm(fmt(T.confirm_cancel, d.cancel, d.key || "–", selected))) return;
    el.disabled = true;
    const r = await call("/api/cancel", { name: selected, id: d.cancel });
    flash(r.ok ? fmt(T.cancelled, d.cancel) : [r.data.error, r.data.hint].filter(Boolean).join(" — "), r.ok ? "ok" : "bad");
    setTimeout(refresh, 1500);
  } else if (d.screen) {
    if (!confirm(fmt(T.confirm_screen, String(d.screen).slice(0, 12), selected))) return;
    takeScreen(selected, d.screen, el);
  } else if (d.screenOpen && state && state.screen) {
    takeScreen(state.screen.name, state.screen.id, el);
  } else if (d.screenClose) {
    await call("/api/screen/close", {});
    flash(T.screen_closed, "ok");
    refresh();
  } else if (d.retry) {
    const r = await call("/api/servers/retry", { name: d.retry });
    if (!r.ok) flash(r.data.error, "bad");
    setTimeout(refresh, 1500);
  } else if (d.remove) {
    if (!confirm(fmt(T.confirm_remove, d.remove))) return;
    const r = await call("/api/servers/remove", { name: d.remove });
    flash(r.ok ? "" : r.data.error, "bad");
    refresh();
  } else if (d.log) {
    openLog(d.log, d.server);
  } else if (d.newRun !== undefined) {
    newRun();
  } else if (d.add !== undefined) {
    openForm(null);
  } else if (d.restore !== undefined) {
    $("import").click();
  } else if (d.cancelKey !== undefined) {
    const s = state.servers.find((x) => x.name === selected);
    const ids = ((s && s.jobs && s.jobs.jobs) || []).filter((j) => (j.concurrency_key ?? "") === d.cancelKey).map((j) => j.id);
    cancelMany(selected, ids, `concurrency_key ${d.cancelKey || T.no_key}`);
  } else if (d.cancelBurst !== undefined) {
    if (track) cancelMany(track.server, track.jobs.filter((j) => j.state === "waiting" || j.state === "running").map((j) => j.id), track.label);
  } else if (d.csv) {
    csvOut(d.csv);
  } else if (d.fixImage) {
    $("image-name").value = d.fixImage;
    $("tools-card").open = true;
    $("tools-card").scrollIntoView({ behavior: "smooth", block: "nearest" });
    $("image-pull").click();
  } else if (d.drain) {
    const draining = d.drain === "true";
    if (!confirm(fmt(draining ? T.confirm_pause : T.confirm_resume, selected))) return;
    const r = await call("/api/drain", { name: selected, draining });
    flash(r.ok ? fmt(draining ? T.paused_ok : T.resumed_ok, selected) : [r.data.error, r.data.hint].filter(Boolean).join(" — "), r.ok ? "ok" : "bad");
    setTimeout(refresh, 800);
  } else if (d.kvRemove) {
    if (!confirm(fmt(T.kv_confirm_remove, d.kvRemove))) return;
    const r = await call("/api/kv/remove", { name: d.kvRemove });
    if (!r.ok) flash(r.data.error, "bad");
    refresh();
  } else if (d.share) {
    openSnap(d.share);
  } else if (d.edit) {
    openForm(state.servers.find((s) => s.name === d.edit));
  }
});

function openForm(server) {
  editing = server || null;
  const form = $("server-form");
  form.reset();
  $("form-title").textContent = server ? fmt(T.edit_title, server.name) : T.add_title;
  field("name").value = server ? server.name : "";
  field("name").readOnly = !!server;
  field("url").value = server ? server.url : "";
  field("fingerprint").value = server ? server.fingerprint : "";
  field("token").required = !server;
  $("token-note").textContent = server ? T.token_keep : T.token_new;
  $("form-error").hidden = true;
  $("form-dialog").showModal();
}

$("server-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = event.target;
  const r = await call("/api/servers", {
    name: field("name").value, url: field("url").value, token: field("token").value, fingerprint: field("fingerprint").value,
  });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("token").value = "";
  $("form-dialog").close();
  selected = field("name").value.trim(); store.set("monitor.selected", selected);
  flash("");
  setTimeout(refresh, 800);
});

$("read-fp").addEventListener("click", async () => {
  const form = $("server-form");
  const r = await call("/api/fingerprint", { url: field("url").value });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("fingerprint").value = r.data.fingerprint;
  $("form-error").textContent = fmt(T.fp_read, r.data.fingerprint);
  $("form-error").className = "warn small";
  $("form-error").hidden = false;
});

$("form-cancel").addEventListener("click", () => { $("server-form").token.value = ""; $("form-dialog").close(); });
$("add").addEventListener("click", () => openForm(null));

// ---- the snapshot: this monitor whole, to restore on another PC

const PAGE_KEYS = ["monitor.lang", "monitor.selected", "monitor.ended.failed", "monitor.ended.limit", "monitor.notify"];
function pagePrefs() {
  const out = {};
  for (const key of PAGE_KEYS) { const v = store.get(key); if (v != null) out[key] = v; }
  return out;
}
const snapError = (text) => { $("snap-error").textContent = text; $("snap-error").hidden = !text; };
// The same dialog shares one server: always sealed, nothing else in it.
let sharing = null;
function openSnap(server) {
  sharing = server;
  $("snap-form").reset(); snapError("");
  $("snap-form").querySelector("h2").textContent = server ? fmt(T.share_title, server) : T.snap_title;
  $("snap-form").querySelector("p").textContent = server ? T.share_intro : T.snap_intro;
  $("snap-dialog").showModal();
}
$("export").addEventListener("click", () => openSnap(null));
$("snap-cancel").addEventListener("click", () => { $("snap-form").reset(); $("snap-dialog").close(); });
$("snap-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const f = event.target;
  const password = f.elements.password.value;
  if (password !== f.elements.again.value) { snapError(T.snap_mismatch); return; }
  if (!password && sharing) { snapError(T.share_needs_password); return; }
  if (!password && !confirm(T.snap_clear_warn)) return;
  const body = sharing ? { password, server: sharing } : { password, page: pagePrefs() };
  let response;
  try {
    response = await fetch("/api/export", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  } catch (_) { snapError(T.local_down); return; }
  if (!response.ok) { let e = String(response.status); try { e = (await response.json()).error || e; } catch (_) { /* not JSON */ } snapError(e); return; }
  const name = sharing ? `shutup-and-run-server-${sharing.replace(/[^A-Za-z0-9._-]/g, "-")}-${runNow()}.json` : `shutup-and-run-monitor-${runNow()}.json`;
  download(await response.blob(), name);
  f.reset(); $("snap-dialog").close();
  flash(fmt(sharing ? T.share_saved : T.snap_saved, name), "ok");
});

// A restore is looked at first (preview), then done: all of it or none.
let restoring = null;
const restoreForm = () => $("restore-form");
function restoreBody(preview) {
  const f = restoreForm();
  return { file: restoring.file, password: f.elements.password.value, replace: f.elements.mode.value === "mirror", preview };
}
$("import").addEventListener("change", async (event) => {
  const file = event.target.files[0];
  event.target.value = "";
  if (!file) return;
  let parsed;
  try { parsed = JSON.parse(await file.text()); } catch (e) { flash(fmt(T.bad_file, e.message), "bad"); return; }
  restoring = { file: parsed, name: file.name, plan: null };
  restoreForm().reset();
  // A server shared by its owner joins what this monitor has.
  restoreForm().elements.mode.value = parsed && parsed.share ? "merge" : "mirror";
  $("restore-file").textContent = file.name;
  $("restore-pw").hidden = !(parsed && parsed.sealed);
  $("restore-plan").innerHTML = "";
  $("restore-dialog").showModal();
  if (!$("restore-pw").hidden) restoreForm().elements.password.focus(); else restorePreview();
});
async function restorePreview() {
  if (!restoring) return;
  restoring.plan = null;
  $("restore-go").disabled = true;
  const sealed = !!(restoring.file && restoring.file.sealed);
  if (sealed && !restoreForm().elements.password.value) { $("restore-plan").innerHTML = ""; return; }
  $("restore-plan").innerHTML = `<p class="muted small">…</p>`;
  const r = await call("/api/import", restoreBody(true));
  if (!r.ok) { $("restore-plan").innerHTML = `<p class="bad">${esc(fmt(T.restore_failed, r.data.error))}</p>`; return; }
  const d = r.data, c = d.changes;
  const meta = d.saved_at ? fmt(T.restore_meta, when(Date.parse(d.saved_at) / 1000), d.version || "?", d.sealed ? T.restore_sealed : T.restore_plain) : T.restore_old;
  const list = (label, x) => {
    const parts = [...x.add.map((n) => `<span class="ok">+ ${esc(n)}</span>`), ...x.replace.map((n) => `<span class="warn">~ ${esc(n)}</span>`), ...x.remove.map((n) => `<span class="bad">− ${esc(n)}</span>`)];
    return `<dt>${esc(label)}</dt><dd class="mono">${parts.join(" ") || esc(T.restore_nothing)}</dd>`;
  };
  const page = Object.keys(d.page || {}).map((k) => k.replace("monitor.", ""));
  $("restore-plan").innerHTML = `<p class="muted small">${esc(meta)}</p>
    <dl class="kv">${list(T.restore_servers, c.servers)}${list(T.restore_values, c.values)}${list(T.restore_templates, c.templates)}${c.relays ? list(T.restore_relays, c.relays) : ""}</dl>
    <p class="muted small">${esc(T.restore_legend)}${page.length ? " · " + esc(fmt(T.restore_page, page.join(", "))) : ""}</p>`;
  restoring.plan = d;
  $("restore-go").disabled = false;
}
$("restore-open").addEventListener("click", restorePreview);
restoreForm().elements.password.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); restorePreview(); } });
restoreForm().addEventListener("change", (e) => { if (e.target.name === "mode") restorePreview(); });
$("restore-cancel").addEventListener("click", () => { restoring = null; restoreForm().reset(); $("restore-dialog").close(); });
restoreForm().addEventListener("submit", async (event) => {
  event.preventDefault();
  if (!restoring || !restoring.plan) return;
  const c = restoring.plan.changes;
  const removed = [...c.servers.remove, ...c.values.remove, ...c.templates.remove, ...((c.relays && c.relays.remove) || [])];
  if (removed.length && !confirm(fmt(T.restore_confirm_remove, removed.join(", ")))) return;
  const r = await call("/api/import", restoreBody(false));
  if (!r.ok) { $("restore-plan").innerHTML = `<p class="bad">${esc(fmt(T.restore_failed, r.data.error))}</p>`; return; }
  const name = restoring.name;
  restoring = null;
  restoreForm().reset();
  $("restore-dialog").close();
  const page = r.data.page || {};
  for (const [key, value] of Object.entries(page)) store.set(key, value);
  if (page["monitor.lang"] && page["monitor.lang"] !== LANG) { location.reload(); return; }
  const n = (x) => x.add.length + x.replace.length;
  const done = r.data.changes;
  selected = store.get("monitor.selected") || selected;
  endedPrefs.failed = store.get("monitor.ended.failed") === "1";
  endedPrefs.limit = [20, 100, 500].includes(Number(store.get("monitor.ended.limit"))) ? Number(store.get("monitor.ended.limit")) : 20;
  $("ended-failed").checked = endedPrefs.failed;
  $("ended-limit").value = String(endedPrefs.limit);
  paintNotify();
  flash(fmt(T.restore_done, name, n(done.servers), n(done.values), n(done.templates)), "ok");
  refresh();
});

// ---- a burst

const EXAMPLE = {
  image: "alpine:latest",
  command: ["sh", "-c", "echo lote $LOTE; sleep 20"],
  env: { LOTE: "{i}" },
  job_key: "teste-{run}-{i}",
  concurrency_key: "teste",
  timeout_secs: 300,
};

// What the page already knows, and one read of the image: whether the
// burst would fit now. It changes nothing; the server decides.
async function preflight(request, count, s) {
  const out = [];
  const add = (cls, text, fix) => out.push({ cls, text, fix });
  const missing = [...new Set([...JSON.stringify(request).matchAll(KV_REF)].map((m) => m[1]))].filter((n) => !(state.kv || []).includes(n));
  if (missing.length) add("bad", fmt(T.check_kv, missing.join(", ")));
  if (s.code) { add("bad", fmt(T.check_down, T.codes[s.code] || s.code)); return out; }
  const h = s.health;
  if (!h) return out;
  if (h.draining) add("bad", T.check_paused, `<button type="button" class="small" data-drain="false">${esc(T.fix_resume)}</button>`);
  const sh = h.machine && h.machine.shortage;
  if (sh) add("bad", fmt(T.check_short, sh.resource));
  const free = h.slots_free ?? 0, total = h.slots_total ?? 0;
  if (free >= count) add("ok", fmt(T.check_fit, count, free, total));
  else if (free > 0) add("warn", fmt(T.check_partial, free, count, free, total, count - free));
  else add("warn", fmt(T.check_none, h.slots_used, total));
  const key = request.concurrency_key;
  if (typeof key === "string" && !key.includes("{i}") && !key.includes("{run}")) {
    const n = ((s.jobs && s.jobs.jobs) || []).filter((j) => j.concurrency_key === key).length;
    if (n + count > 1) add(n + count > 2 ? "warn" : "muted", fmt(T.check_key, key, n));
  }
  const image = typeof request.image === "string" ? request.image.trim() : "";
  if (image && !image.includes("{")) {
    const r = await call("/api/images/state", { name: s.name, image });
    const fix = `<button type="button" class="small" data-fix-image="${esc(image)}">${esc(fmt(T.fix_image, image))}</button>`;
    const a = (r.ok && r.data.answer) || {};
    if (!r.ok) add("warn", fmt(T.check_image_unknown, image, [r.data.status, r.data.error].filter(Boolean).join(" ")));
    else if (a.state === "ready") add("ok", fmt(T.check_image_ready, image));
    else if (a.state === "pulling") add("warn", fmt(T.check_image_pulling, image, a.pull_total_bytes ? `${Math.round((100 * (a.pull_done_bytes || 0)) / a.pull_total_bytes)}%` : "…"));
    else if (a.state === "failed") add("bad", fmt(T.check_image_failed, image, a.error || "?"), fix);
    else add("warn", fmt(T.check_image_absent, image), fix);
  }
  return out;
}
const MARK = { ok: "✓", warn: "!", bad: "✗", muted: "·" };
function renderChecks(checks, server) {
  $("push-checks").innerHTML = checks.length ? `<h3>${esc(fmt(T.check_title, server))}</h3><ul class="checks">${checks
    .map((c) => `<li class="${c.cls}"><span class="mark">${MARK[c.cls]}</span> ${esc(c.text)}${c.fix ? " " + c.fix : ""}</li>`).join("")}</ul>` : "";
}
$("push-check").addEventListener("click", async () => {
  let request;
  try { request = JSON.parse($("push-request").value); } catch (e) { $("push-checks").innerHTML = `<p class="bad">${esc(fmt(T.bad_json, e.message))}</p>`; return; }
  const s = state && state.servers.find((x) => x.name === selected);
  if (!s) return;
  $("push-check").disabled = true;
  renderChecks(await preflight(request, Number($("push-count").value) || 1, s), s.name);
  $("push-check").disabled = false;
});

// Several jobs cancelled after one confirmation: each its own DELETE, one
// after another, stopping where the rest would get the same answer.
const STOPS = ["MONITOR_TOKEN_REJECTED", "MONITOR_BANNED", "MONITOR_CERT_CHANGED", "MONITOR_UNREACHABLE"];
async function cancelMany(server, ids, label) {
  if (!ids.length || !confirm(fmt(T.confirm_cancel_many, ids.length, label, server))) return;
  let done = 0, problem = null;
  for (const id of ids) {
    const r = await call("/api/cancel", { name: server, id });
    if (r.ok) { done++; continue; }
    problem = [r.data.error, r.data.hint].filter(Boolean).join(" — ");
    if (STOPS.includes(r.data.code)) break;
  }
  flash(fmt(T.cancelled_many, done, ids.length) + (problem ? " " + fmt(T.cancel_stopped, problem) : ""), problem ? "warn" : "ok");
  setTimeout(refresh, 1500);
}

async function sendBurst() {
  const out = $("push-result");
  let request;
  try { request = JSON.parse($("push-request").value); } catch (e) { out.innerHTML = `<p class="bad">${esc(fmt(T.bad_json, e.message))}</p>`; return; }
  const count = Number($("push-count").value) || 1;
  const target = state.servers.find((x) => x.name === selected);
  $("push-send").disabled = true;
  const checks = target ? await preflight(request, count, target) : [];
  $("push-send").disabled = false;
  renderChecks(checks, selected);
  const lines = checks.map((c) => `${MARK[c.cls]} ${c.text}`).join("\n");
  if (!confirm(fmt(T.confirm_push, count, selected) + (lines ? "\n\n" + lines : ""))) return;
  const server = selected;
  $("push-send").disabled = true;
  out.innerHTML = `<p class="muted">${esc(T.pushing)}</p>`;
  const r = await call("/api/push", { name: server, request, count });
  $("push-send").disabled = false;
  if (!r.ok) { out.innerHTML = `<p class="bad">${esc([r.data.error, r.data.hint].filter(Boolean).join(" — "))}</p>`; return; }
  const d = r.data;
  const key = typeof request.job_key === "string" ? request.job_key : null;
  const hasRun = JSON.stringify(request).includes("{run}");
  let html = `<p class="${d.accepted || d.already_there ? "ok" : "warn"}">${esc(fmt(T.push_done, d.sent, d.asked, d.accepted, d.already_there))}</p>`;
  if (hasRun && d.run) html += `<p class="muted small">${esc(fmt(T.run_label, d.run))}</p>`;
  if (d.already_ended) {
    const ran = d.jobs.filter((j) => j.job_status === "exited").slice(0, 5)
      .map((j) => `${j.job_key ?? j.id} (${outcome({ reason: j.job_reason, exit_code: j.exit_code })}${j.ended_at ? ", " + span(state.now - j.ended_at) : ""})`);
    html += `<div class="card banner warn"><p>${esc(fmt(T.already_ended, d.already_ended))}</p>
      <p class="small mono">${esc(fmt(T.already_ran, ran.join(", ")))}${d.already_ended > ran.length ? " …" : ""}</p>
      ${key && !key.includes("{run}") ? `<button type="button" class="primary" data-new-run="">${esc(T.new_run)}</button>` : ""}</div>`;
  }
  if (d.stopped_early) html += `<p class="warn">${esc(T.push_stopped)}</p>`;
  const p = d.first_problem;
  if (p) {
    html += `<p class="bad"><code>${esc([p.status || "", p.reason, p.error].filter(Boolean).join(" "))}</code>${p.hint ? " — " + esc(p.hint) : ""}</p>`;
    // The next step, one click away, behind the same confirmation.
    if (p.reason === "image_not_present" && typeof request.image === "string") {
      html += `<div class="fix"><button type="button" data-fix-image="${esc(request.image)}">${esc(fmt(T.fix_image, request.image))}</button></div>`;
    } else if (p.reason === "draining") {
      html += `<div class="fix"><button type="button" data-drain="false">${esc(T.fix_resume)}</button></div>`;
    }
  }
  if (d.retry_after) html += `<p class="muted">${esc(fmt(hasRun ? T.push_retry_run : T.push_retry, d.retry_after))}</p>`;
  html += `<h3>${esc(T.answers)}</h3><table><tbody>${Object.entries(d.by_answer).map(([k, n]) => `<tr><td class="mono">${esc(k)}</td><td>${esc(n)}</td></tr>`).join("")}</tbody></table>`;
  out.innerHTML = html;
  const ids = d.jobs.filter((j) => j.id);
  track = ids.length ? {
    server,
    label: key ? `job_key ${key}` : `${ids.length}`,
    run: d.run,
    jobs: ids.map((j) => j.job_status === "exited"
      ? { i: j.i, job_key: j.job_key, id: j.id, state: isBad({ reason: j.job_reason, exit_code: j.exit_code }) ? "failed" : "ok", reason: j.job_reason, exit: j.exit_code }
      : { i: j.i, job_key: j.job_key, id: j.id, state: "waiting" }),
  } : null;
  if (track) track.done = !trackOpen();
  renderTrack();
  setTimeout(refresh, 1500);
}
$("push-send").addEventListener("click", sendBurst);

// The same request with {run} in its job_key: a new job, where the key
// alone answers 200 with the one that ran.
function newRun() {
  let request;
  try { request = JSON.parse($("push-request").value); } catch (_) { return; }
  const key = request.job_key;
  if (typeof key !== "string" || key.includes("{run}")) return;
  request.job_key = key.includes("{i}") ? key.replace("{i}", "{run}-{i}") : key + "-{run}";
  $("push-request").value = JSON.stringify(request, null, 2);
  note("tpl-note", fmt(T.new_run_note, request.job_key), "ok");
  sendBurst();
}

// ---- following a burst: its jobs, from the running and the ended lists

let track = null;
const trackOpen = () => !!track && track.jobs.some((j) => j.state === "waiting" || j.state === "running");
function updateTrack() {
  if (!track || !trackOpen()) return;
  const s = (state.servers || []).find((x) => x.name === track.server);
  if (!s) return;
  const running = new Set(((s.jobs && s.jobs.jobs) || []).map((j) => j.id));
  const ended = new Map();
  for (const j of ((extra[s.name] && extra[s.name].jobs) || []).concat((s.ended && s.ended.jobs) || [])) ended.set(j.id, j);
  for (const t of track.jobs) {
    if (t.state === "ok" || t.state === "failed") continue;
    const e = ended.get(t.id);
    if (e) {
      Object.assign(t, { state: isBad(e) ? "failed" : "ok", reason: e.reason, exit: e.exit_code, oom: e.oom_killed,
        duration: e.duration_secs, cpu_ms: e.cpu_ms, memory_peak: e.memory_peak_bytes, ended_at: e.ended_at });
    } else if (running.has(t.id)) t.state = "running";
  }
  if (!trackOpen() && !track.done) { track.done = true; burstAlert(); }
  renderTrack();
}
function burstAlert() {
  if (!alertsOn()) return;
  const n = (c) => track.jobs.filter((j) => j.state === c).length;
  try {
    const note = new Notification(`${track.server}: ${fmt(T.alert_burst, n("ok"), n("failed"))}`, { tag: "monitor-burst" });
    note.onclick = () => { window.focus(); $("push-card").open = true; $("push-track").scrollIntoView({ block: "nearest" }); note.close(); };
  } catch (_) { /* not shown */ }
}
function median(sorted) {
  const m = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[m] : (sorted[m - 1] + sorted[m]) / 2;
}
function renderTrack() {
  const box = $("push-track");
  if (!track) { box.innerHTML = ""; return; }
  const n = (c) => track.jobs.filter((j) => j.state === c).length;
  const cls = { ok: "ok", failed: "bad", running: "warn", waiting: "muted" };
  const shown = track.jobs.slice(0, 200);
  const open = n("waiting") + n("running");
  const took = track.jobs.map((j) => j.duration).filter((v) => v != null).sort((a, b) => a - b);
  const reasons = {};
  for (const j of track.jobs.filter((x) => x.state === "failed")) {
    const why = outcome({ reason: j.reason, exit_code: j.exit, oom_killed: j.oom });
    reasons[why] = (reasons[why] || 0) + 1;
  }
  const why = Object.entries(reasons).sort((a, b) => b[1] - a[1]).map(([k, c]) => `${k} ×${c}`).join(", ");
  box.innerHTML = `<h3>${esc(T.track_title)} · ${esc(track.server)}</h3>
    <p class="small">${esc(fmt(T.track_summary, n("running"), n("ok"), n("failed"), n("waiting")))}</p>
    ${open ? "" : `<p class="${n("failed") ? "warn" : "ok"}">${esc(fmt(T.track_done, n("ok"), n("failed")))}</p>`}
    ${took.length ? `<p class="small muted">${esc(fmt(T.track_stats, span(median(took)), span(took[took.length - 1])))}</p>` : ""}
    ${why ? `<p class="small warn">${esc(fmt(T.track_reasons, why))}</p>` : ""}
    <div class="row">${open ? `<button type="button" class="small danger" data-cancel-burst="">${esc(fmt(T.cancel_burst, open))}</button>` : ""}
      <button type="button" class="small" data-csv="burst">${esc(T.csv)}</button></div>
    <div class="table-wrap track"><table><tbody>${shown.map((j) => `<tr><td>${esc(j.i)}</td>
      <td class="mono">${esc(j.job_key ?? "–")}</td><td class="mono" title="${esc(j.id)}">${esc(String(j.id).slice(0, 12))}</td>
      <td class="${cls[j.state]}">${esc(T["track_" + j.state])}</td>
      <td class="small muted">${j.state === "ok" || j.state === "failed" ? esc(outcome({ reason: j.reason, exit_code: j.exit, oom_killed: j.oom })) : ""}</td>
      <td><button type="button" class="small" data-log="${esc(j.id)}" data-server="${esc(track.server)}">${esc(T.log)}</button></td></tr>`).join("")}</tbody></table></div>
    ${track.jobs.length > shown.length ? `<p class="muted small">… ${esc(track.jobs.length - shown.length)}</p>` : ""}`;
}

function csvOut(which) {
  let rows, cols, name;
  if (which === "burst" && track) {
    rows = track.jobs.map((j) => ({ i: j.i, job_key: j.job_key, id: j.id, state: j.state, reason: j.reason, exit_code: j.exit, oom_killed: j.oom,
      duration_secs: j.duration, cpu_ms: j.cpu_ms, memory_peak_bytes: j.memory_peak, ended_at: iso(j.ended_at) }));
    cols = ["i", "job_key", "id", "state", "reason", "exit_code", "oom_killed", "duration_secs", "cpu_ms", "memory_peak_bytes", "ended_at"];
    name = `shutup-and-run-${track.server}-burst-${track.run || runNow()}.csv`;
  } else if (which === "ended" && endedShown.server) {
    rows = endedShown.jobs.map((j) => Object.assign({}, j, { ended_at: iso(j.ended_at) }));
    cols = ["id", "job_key", "concurrency_key", "image", "reason", "exit_code", "oom_killed", "ended_at", "duration_secs", "cpu_ms", "memory_peak_bytes"];
    name = `shutup-and-run-${endedShown.server}-ended-${runNow()}.csv`;
  } else return;
  download(new Blob([csv(rows, cols)], { type: "text/csv" }), name.replace(/[^A-Za-z0-9._-]+/g, "_"));
}

$("local-load").addEventListener("click", async () => {
  const note = $("local-note");
  note.className = "small muted"; note.textContent = "…";
  const r = await call("/api/local/tasks", {});
  if (!r.ok) { note.className = "small bad"; note.textContent = r.data.error; return; }
  if (!r.data.names.length) { note.textContent = T.local_none; return; }
  const list = $("local-list");
  list.innerHTML = `<option value="">${esc(T.local_pick)}</option>` + r.data.names.map((n) => `<option>${esc(n)}</option>`).join("");
  list.hidden = false; note.textContent = "";
});

$("local-list").addEventListener("change", async (event) => {
  const name = event.target.value;
  if (!name) return;
  const note = $("local-note");
  const r = await call("/api/local/task", { name });
  if (!r.ok) { note.className = "small bad"; note.textContent = r.data.error; return; }
  $("push-request").value = JSON.stringify(r.data.request, null, 2);
  const missing = r.data.missing || [];
  note.className = missing.length ? "small warn" : "small ok";
  note.textContent = fmt(T.local_loaded_plain, name) + (missing.length ? " " + fmt(T.local_missing, missing.join(", ")) : "");
});

// ---- templates

let templateNames = "";
function renderTemplates() {
  const names = JSON.stringify((state.templates || []).map((t) => t.name));
  if (names === templateNames) return;
  templateNames = names;
  const list = $("tpl-list");
  const keep = list.value;
  list.innerHTML = `<option value="">${esc(T.tpl_pick)}</option>` + (state.templates || []).map((t) => `<option>${esc(t.name)}</option>`).join("");
  list.value = (state.templates || []).some((t) => t.name === keep) ? keep : "";
}

function note(id, text, cls) { const el = $(id); el.className = "small " + (cls || "muted"); el.textContent = text; }

$("tpl-load").addEventListener("click", () => {
  const t = (state.templates || []).find((x) => x.name === $("tpl-list").value);
  if (!t) return;
  $("push-request").value = JSON.stringify(t.request, null, 2);
  $("push-count").value = t.count || 1;
  note("tpl-note", t.server && t.server !== selected ? fmt(T.tpl_loaded_server, t.name, t.server) : fmt(T.tpl_loaded, t.name), "ok");
});

$("tpl-save").addEventListener("click", async () => {
  let request;
  try { request = JSON.parse($("push-request").value); } catch (e) { note("tpl-note", fmt(T.bad_json, e.message), "bad"); return; }
  const name = prompt(T.tpl_name, $("tpl-list").value || "");
  if (!name) return;
  const r = await call("/api/templates", { name, request, count: Number($("push-count").value) || 1, server: selected || null });
  note("tpl-note", r.ok ? fmt(T.tpl_saved, r.data.name) : r.data.error, r.ok ? "ok" : "bad");
  await refresh();
  if (r.ok) $("tpl-list").value = r.data.name;
});

$("tpl-delete").addEventListener("click", async () => {
  const name = $("tpl-list").value;
  if (!name || !confirm(fmt(T.tpl_confirm_delete, name))) return;
  const r = await call("/api/templates/remove", { name });
  note("tpl-note", r.ok ? "" : r.data.error, r.ok ? "muted" : "bad");
  refresh();
});

// ---- values

let kvNames = "";
function renderKv() {
  const names = JSON.stringify(state.kv || []);
  if (names === kvNames) return;
  kvNames = names;
  $("kv-list").innerHTML = (state.kv || []).length
    ? `<div class="chips">${state.kv.map((n) => `<span class="tag mono">${esc(n)}<button type="button" class="small danger" data-kv-remove="${esc(n)}">×</button></span>`).join("")}</div>`
    : `<p class="muted small">${esc(T.kv_none)}</p>`;
}

$("kv-save").addEventListener("click", async () => {
  const name = $("kv-name").value.trim();
  const r = await call("/api/kv", { name, value: $("kv-value").value });
  $("kv-value").value = "";
  note("kv-note", r.ok ? fmt(T.kv_saved, r.data.name) : r.data.error, r.ok ? "ok" : "bad");
  if (r.ok) $("kv-name").value = "";
  refresh();
});

// ---- for n8n: the request as curl, or as an HTTP Request node

const KV_REF = /\{\{\s*kv\.([A-Za-z0-9_.-]+)\s*\}\}/g;
function shaped(value, i, run) {
  if (typeof value === "string") return value.replace(KV_REF, (_, n) => "REPLACE_ME_" + n).split("{i}").join(i).split("{run}").join(run);
  if (Array.isArray(value)) return value.map((v) => shaped(v, i, run));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, shaped(v, i, run)]));
  return value;
}
// {run} as the monitor makes it: the UTC time, 20261130-142205.
const runNow = () => new Date().toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");
const quote = (text) => "'" + text.replace(/'/g, "'\\''") + "'";

function asCurl(url, request) {
  return [
    "curl -sS -k -X POST " + quote(url + "/v1/jobs"),
    "  -H 'Authorization: Bearer " + T.token_placeholder + "'",
    "  -H 'Content-Type: application/json'",
    "  --data-raw " + quote(JSON.stringify(shaped(request, "1", runNow()))),
  ].join(" \\\n");
}

function asN8n(url, server, request) {
  const node = {
    parameters: {
      method: "POST",
      url: url + "/v1/jobs",
      authentication: "genericCredentialType",
      genericAuthType: "httpHeaderAuth",
      sendBody: true,
      specifyBody: "json",
      jsonBody: "=" + JSON.stringify(shaped(request, "{{ $json.i }}", "{{ $execution.id }}"), null, 2),
      options: { allowUnauthorizedCerts: true, timeout: 20000, response: { response: { fullResponse: true, neverError: true } } },
    },
    name: "shutup-and-run " + server,
    type: "n8n-nodes-base.httpRequest",
    typeVersion: 4.2,
    position: [0, 0],
  };
  return JSON.stringify({ nodes: [node], connections: {} }, null, 2);
}

async function copyOut(text, noteText) {
  $("copy-out").value = text;
  $("copy-box").hidden = false;
  let copied = false;
  try { await navigator.clipboard.writeText(text); copied = true; } catch (_) { /* not allowed: the box has it */ }
  $("copy-note").textContent = copied ? noteText : T.copy_manual + " " + noteText.replace(/^[^.]*\.\s*/, "");
}

function requestForCopy() {
  try { return JSON.parse($("push-request").value); } catch (e) { $("push-result").innerHTML = `<p class="bad">${esc(fmt(T.bad_json, e.message))}</p>`; return null; }
}
$("copy-curl").addEventListener("click", () => {
  const s = state.servers.find((x) => x.name === selected); const request = requestForCopy();
  if (s && request) copyOut(asCurl(s.url, request), T.copy_curl_note);
});
$("copy-n8n").addEventListener("click", () => {
  const s = state.servers.find((x) => x.name === selected); const request = requestForCopy();
  if (s && request) copyOut(asN8n(s.url, s.name, request), T.copy_n8n_note);
});

// ---- preparing an image

let imageTimer = null;
async function checkImage() {
  const image = $("image-name").value.trim();
  if (!image || !selected) return null;
  const r = await call("/api/images/state", { name: selected, image });
  if (!r.ok) { note("image-state", [r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad"); return null; }
  const a = r.data.answer || {};
  let text = a.state || "?";
  if (a.pull_total_bytes) text += ` ${Math.round((100 * (a.pull_done_bytes || 0)) / a.pull_total_bytes)}%`;
  if (a.error) text += " — " + a.error;
  note("image-state", fmt(T.image_state, image, text), a.state === "ready" ? "ok" : a.state === "failed" ? "bad" : "warn");
  return a.state;
}
$("image-check").addEventListener("click", checkImage);
$("image-pull").addEventListener("click", async () => {
  const image = $("image-name").value.trim();
  if (!image || !confirm(fmt(T.confirm_image, image, selected))) return;
  const r = await call("/api/images/pull", { name: selected, image });
  if (!r.ok) { note("image-state", [r.data.status, r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad"); return; }
  clearInterval(imageTimer);
  let tries = 0;
  imageTimer = setInterval(async () => {
    const now = await checkImage();
    if (now !== "pulling" || ++tries > 200) clearInterval(imageTimer);
  }, 3000);
  checkImage();
});

// ---- alerts: the browser's own notifications, when the person turns them on

let alertWas = null;
let endedSeen = {};
function alertsOn() { return store.get("monitor.notify") === "1" && "Notification" in window && Notification.permission === "granted"; }
function paintNotify() { $("notify").textContent = alertsOn() ? T.notify_on : T.notify_off; }
$("notify").addEventListener("click", async () => {
  if (alertsOn()) { store.set("monitor.notify", "0"); paintNotify(); return; }
  if (!("Notification" in window)) { flash(T.notify_denied, "bad"); return; }
  const permission = await Notification.requestPermission();
  if (permission !== "granted") { flash(T.notify_denied, "bad"); return; }
  store.set("monitor.notify", "1"); paintNotify();
});

function alertOf(s) {
  if (s.code) return T.codes[s.code] || s.code;
  const m = (s.health && s.health.machine) || {};
  if (m.min_free_disk_bytes && m.disk_free_bytes < 2 * m.min_free_disk_bytes) return T.alert_disk;
  return "";
}
function alerts() {
  const now = Object.fromEntries((state.servers || []).map((s) => [s.name, alertOf(s)]));
  if (alertWas && alertsOn()) {
    for (const s of state.servers || []) {
      const was = alertWas[s.name] || "";
      if (now[s.name] && now[s.name] !== was) {
        try { new Notification(`${s.name}: ${now[s.name]}`, { body: s.hint || s.detail || "", tag: "monitor-" + s.name }); } catch (_) { /* not shown */ }
      }
    }
  }
  alertWas = now;
  // A job that ended badly since the last reading, once each.
  for (const s of state.servers || []) {
    if (!s.ended) continue;
    const jobs = s.ended.jobs || [];
    const was = endedSeen[s.name];
    if (was && alertsOn()) {
      const fresh = jobs.filter((j) => !was.has(j.id) && isBad(j));
      if (fresh.length) {
        const j = fresh[0];
        const more = fresh.length > 1 ? " · " + fmt(T.alert_more, fresh.length - 1) : "";
        try {
          const note = new Notification(`${s.name}: ${fmt(T.alert_failed, j.job_key || String(j.id).slice(0, 12), outcome(j))}`, { body: more.slice(3), tag: "monitor-failed-" + s.name });
          note.onclick = () => { window.focus(); selected = s.name; store.set("monitor.selected", selected); render(); openLog(j.id, s.name); note.close(); };
        } catch (_) { /* not shown */ }
      }
    }
    endedSeen[s.name] = new Set(jobs.map((j) => j.id));
  }
}

// ---- a job's log

let logFor = null;
let logTimer = null;
let logBusy = false;
let logRaw = "";
// A line that looks like an error, in English or Portuguese. Only a mark.
const ERR_LINE = /\b(errors?|erros?|fail(ed|ure|s)?|falh(a|as|ou)|exception|traceback|panic(ked)?|fatal|critical|denied|refused|killed)\b/i;
function paintLog() {
  const pre = $("log-text");
  const q = $("log-filter").value.trim().toLowerCase();
  const lines = logRaw ? logRaw.replace(/\n$/, "").split("\n") : [];
  const shown = q ? lines.filter((l) => l.toLowerCase().includes(q)) : lines;
  const errors = lines.filter((l) => ERR_LINE.test(l)).length;
  pre.innerHTML = !lines.length ? esc(T.log_empty) : shown.map((l) => (ERR_LINE.test(l) ? `<span class="err">${esc(l)}</span>` : esc(l))).join("\n") || "–";
  $("log-count").textContent = [q ? fmt(T.log_shown, shown.length, lines.length) : "", errors ? fmt(T.log_errors, errors) : ""].filter(Boolean).join(" · ");
  $("log-first-error").disabled = !errors;
}
function stopLive() { clearInterval(logTimer); logTimer = null; }
// quiet: the same job again, keeping the view; it follows the end only
// when the person was already there.
async function openLog(id, server, quiet) {
  if (quiet && logBusy) return;
  logFor = { name: server || selected, id };
  const pre = $("log-text");
  if (!quiet) {
    $("log-title").textContent = id;
    $("log-meta").textContent = "…";
    $("log-filter").value = "";
    $("log-count").textContent = "";
    logRaw = "";
    pre.textContent = "";
    if (!$("log-dialog").open) $("log-dialog").showModal();
  }
  const atEnd = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 40;
  logBusy = true;
  const r = await call("/api/log", logFor);
  logBusy = false;
  if (!r.ok) { $("log-meta").textContent = [r.data.status, r.data.error, r.data.hint].filter(Boolean).join(" — "); stopLive(); $("log-live").checked = false; return; }
  const job = r.data.answer || {};
  const running = job.status === "running";
  let meta = fmt(T.log_meta, logFor.name, [job.reason || (running ? T.running : job.status), job.exit_code != null ? `${T.exit} ${job.exit_code}` : null].filter(Boolean).join(" · "));
  if (!running && $("log-live").checked) { $("log-live").checked = false; stopLive(); meta += " · " + T.log_ended_now; }
  $("log-live").disabled = !running;
  $("log-meta").textContent = meta;
  logRaw = job.logs || "";
  paintLog();
  if (!quiet || atEnd) pre.scrollTop = pre.scrollHeight;
}
$("log-live").addEventListener("change", () => {
  stopLive();
  if (!$("log-live").checked || !logFor) return;
  logTimer = setInterval(() => {
    if ($("log-dialog").open && logFor) openLog(logFor.id, logFor.name, true); else stopLive();
  }, 5000);
  openLog(logFor.id, logFor.name, true);
});
$("log-dialog").addEventListener("close", () => { stopLive(); $("log-live").checked = false; });
$("log-refresh").addEventListener("click", () => logFor && openLog(logFor.id, logFor.name, true));
$("log-close").addEventListener("click", () => $("log-dialog").close());
$("log-filter").addEventListener("input", paintLog);
$("log-first-error").addEventListener("click", () => {
  const first = $("log-text").querySelector(".err");
  if (!first) return;
  first.scrollIntoView({ block: "center" });
  first.classList.add("hit");
  setTimeout(() => first.classList.remove("hit"), 1500);
});
$("log-copy").addEventListener("click", async () => {
  const pre = $("log-text");
  try { await navigator.clipboard.writeText(logRaw); } catch (_) {
    const range = document.createRange(); range.selectNodeContents(pre);
    const sel = window.getSelection(); sel.removeAllRanges(); sel.addRange(range);
    return;
  }
  $("log-copy").textContent = T.log_copied;
  setTimeout(() => { $("log-copy").textContent = T.log_copy; }, 1500);
});
$("log-download").addEventListener("click", () => {
  if (!logFor) return;
  download(new Blob([logRaw], { type: "text/plain" }), `shutup-and-run-${logFor.id}.log`);
});

// ---- start

$("add").textContent = T.add;
$("export").textContent = T.export;
document.querySelector("#import-label span").textContent = T.import;
$("docs-link").textContent = T.docs;
$("docs-link").href = "/docs?lang=" + LANG;
if ($("web-link")) $("web-link").textContent = T.web_link;
document.documentElement.lang = LANG === "pt" ? "pt-BR" : "en";
$("lang").textContent = LANG === "pt" ? "EN" : "PT";
// ---- relays of internet sharing: their PCs, a new PC, the env for containers

const pick = { relay: null, ids: [] };
function pcRows(r) {
  const listed = Array.isArray(r.pcs) ? r.pcs : [];
  const rows = listed.map((p) => ({ ...p }));
  // Seen connected here before and not on the relay's list now: the relay
  // restarted while this PC was off. Down since this monitor last saw it.
  const seen = r.seen || {};
  for (const id of Object.keys(seen)) if (!rows.some((p) => p.id === id)) rows.push({ id, absent: true, connected: false, seen_secs_ago: Math.max(0, (state.now || 0) - seen[id]) });
  for (const id of Object.keys(r.invited || {})) if (!rows.some((p) => p.id === id)) rows.push({ id, never: true });
  return rows;
}
// Joined from the public invitation and not approved here yet.
const pendingPc = (r, p) => p.public && !(r.invited || {})[p.id];
// A PC the relay knew that is not connected now: a client's machine off,
// or its internet down. Shown on the card's title too, closed or not.
const downPcs = (r) => r.code ? [] : pcRows(r).filter((p) => !p.never && !p.connected && !p.waiting && !pendingPc(r, p));
function flagText(p) {
  const ports = Object.entries(p.ports || {}).map(([port, n]) => `${port} (${n})`).join(", ");
  return (p.flags || []).map((f) => f === "many_users" ? fmt(T.flags.many_users, p.users_hour) : `${T.flags[f] || f}${ports ? ": " + ports : ""}`);
}
// The relay's certificate expires within 14 days (its renewal is not running).
const certSoon = (r) => !r.code && r.certificate && typeof r.certificate.days_left === "number" && r.certificate.days_left < 14;
// Not connected because the PC waits (paused, battery, ...): said, not an alarm.
const waitingPcs = (r) => r.code ? [] : pcRows(r).filter((p) => p.waiting);
function waitText(w) {
  const why = (T.waits || {})[w.code] || w.code;
  if (w.resumes_secs == null) return fmt(T.pc_wait, why);
  const at = new Date(Date.now() + w.resumes_secs * 1000);
  return fmt(T.pc_wait_until, at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }), why);
}
function renderRelays() {
  const relays = state.relays || [];
  if (pick.relay && !relays.some((r) => r.name === pick.relay)) { pick.relay = null; pick.ids = []; }
  const down = relays.flatMap((r) => downPcs(r).map((p) => p.id));
  // Something unusual to look at: a flag on a PC, or an address trying passwords.
  const flagged = relays.flatMap((r) => r.code ? [] : [...pcRows(r).filter((p) => (p.flags || []).length).map((p) => p.id), ...(r.suspects || []).map((x) => x.from)]);
  const pending = relays.flatMap((r) => r.code ? [] : pcRows(r).filter((p) => pendingPc(r, p)).map((p) => p.id));
  const expiring = relays.filter((r) => certSoon(r)).map((r) => `${r.name}: ${fmt(T.relay_cert, r.certificate.days_left)}`);
  $("relays-alert").textContent = [
    ...expiring,
    down.length ? fmt(T.relays_alert, down.length, down.join(", ")) : "",
    flagged.length ? fmt(T.relays_flag_alert, flagged.join(", ")) : "",
    pending.length ? fmt(T.relay_pending, pending.join(", ")) : "",
  ].filter(Boolean).join(" · ");
  const count = down.length + flagged.length;
  document.title = (count ? `(${count}) ` : "") + document.title.replace(/^\(\d+\) /, "");
  $("relays-list").innerHTML = relays.length ? relays.map((r) => {
    const rows = pcRows(r);
    const on = rows.filter((p) => p.connected);
    const sum = (key) => on.reduce((n, p) => n + (p[key] || 0), 0);
    const off = downPcs(r).map((p) => p.id);
    const waits = waitingPcs(r).map((p) => p.id);
    const pending = rows.filter((p) => pendingPc(r, p)).map((p) => p.id);
    const flagged = rows.filter((p) => (p.flags || []).length).map((p) => p.id);
    const stopped = rows.filter((p) => p.suspended || (r.suspended || []).includes(p.id)).map((p) => p.id);
    const extra = [[pending, "warn", T.relay_pending], [flagged, "bad", T.relay_flagged], [stopped, "warn", T.relay_suspended]]
      .filter(([ids]) => ids.length).map(([ids, cls, text]) => ` <span class="${cls}">${esc(fmt(text, ids.join(", ")))}</span>`).join("");
    const suspects = (r.suspects || []).map((x) => `${x.from} (${x.wrong_logins})`).join(", ");
    const cert = certSoon(r) ? ` <span class="bad">${esc(fmt(T.relay_cert, r.certificate.days_left))}</span>` : "";
    const head = (r.code
      ? `<span class="bad">${esc(T.codes[r.code] || r.code)}</span> <span class="muted small">${esc(r.detail)}${r.hint ? " — " + esc(r.hint) : ""}</span>`
      : r.ok_at ? `<span class="ok">${esc(fmt(T.relay_sum, on.length, rows.length, sum("streams"), sum("users")))}</span>${off.length ? ` <span class="bad">${esc(fmt(T.relay_down, off.join(", ")))}</span>` : ""}${waits.length ? ` <span class="warn">${esc(fmt(T.relay_waiting, waits.join(", ")))}</span>` : ""}${extra}` : `<span class="muted">${esc(T.first)}</span>`) + cert;
    const body = rows.length ? `<div class="table-wrap"><table><thead><tr><th></th><th>${esc(T.pc)}</th><th>${esc(T.pc_state)}</th><th>${esc(T.pc_from)}</th><th>${esc(T.pc_streams)}</th><th>${esc(T.pc_users)}</th><th>${esc(T.pc_busy)}</th><th>${esc(T.pc_bytes)}</th><th>${esc(T.pc_version)}</th><th>${esc(T.pc_value)}</th><th></th></tr></thead><tbody>${rows.map((p) => {
      const n = pick.relay === r.name ? pick.ids.indexOf(p.id) : -1;
      const value = (r.invited || {})[p.id];
      const suspended = p.suspended || (r.suspended || []).includes(p.id);
      const flags = flagText(p);
      const notes = (pendingPc(r, p) ? ` <span class="warn small">${esc(T.pc_pending)}</span>` : "")
        + (suspended ? ` <span class="warn small">${esc(T.pc_suspended)}</span>` : "")
        + flags.map((f) => ` <span class="bad small">${esc(f)}</span>`).join("");
      const actions = (pendingPc(r, p) && !p.absent ? `<button type="button" class="small primary" data-approve="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_approve)}</button> ` : "")
        + (p.never ? "" : suspended ? `<button type="button" class="small" data-resume="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_resume)}</button> ` : `<button type="button" class="small" data-suspend="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_suspend)}</button> `);
      const stateText = p.never ? `<span class="muted">${esc(T.pc_never)}</span>`
        : p.connected ? `<span class="ok">${esc(fmt(T.pc_up, span(p.connected_secs ?? 0)))}</span>`
        : p.waiting ? `<span class="warn">${esc(waitText(p.waiting))}</span>`
        : `<span class="bad">${esc(fmt(T.pc_down, span(p.seen_secs_ago ?? 0)))}</span>`;
      return `<tr><td class="pick"><button type="button" class="small" data-pick="${esc(p.id)}" data-relay="${esc(r.name)}">${n >= 0 ? `<span class="order">${n + 1}</span>` : "+"}</button></td>
        <td class="mono"><span class="dot ${p.connected ? "ok" : p.never ? "" : p.waiting ? "warn" : "bad"}"></span> ${esc(p.id)}</td>
        <td>${stateText}${notes}</td>
        <td class="mono">${esc(p.from || "")}</td>
        <td>${p.never || p.absent ? "" : esc(`${p.streams ?? p.open ?? 0}/140`)}</td>
        <td>${p.never || p.absent ? "" : esc(p.users ?? 0)}</td>
        <td class="${p.busy ? "warn" : ""}">${p.never || p.absent ? "" : esc(p.busy ?? 0)}${p.busy_secs_ago != null ? ` <span class="muted small">(${esc(span(p.busy_secs_ago))})</span>` : ""}</td>
        <td>${p.never || p.absent ? "" : esc(`${bytes(p.received_bytes || 0)} / ${bytes(p.sent_bytes || 0)}`)}</td>
        <td class="mono ${p.version && p.version !== state.version ? "warn" : ""}">${p.never ? "" : p.version ? esc(p.version) : p.from ? `<span class="warn">${esc(T.pc_old)}</span>` : ""}</td>
        <td class="mono">${value ? esc(value) : ""}</td>
        <td class="actions">${actions}${value || (r.seen || {})[p.id] != null ? `<button type="button" class="small" data-forget="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_forget)}</button>` : ""}</td></tr>`;
    }).join("")}</tbody></table></div>${suspects ? `<p class="bad small">${esc(fmt(T.relay_suspects, suspects))}</p>` : ""}<p class="muted small">${esc(T.pick_note)}</p>` : "";
    return `<div class="relay"><div class="row"><strong>${esc(r.name)}</strong> <span class="mono muted">${esc((r.tls ? "TLS " : "") + r.address)}</span> ${head}
      <span class="grow"></span>
      <button type="button" class="small primary" data-invite="${esc(r.name)}">${esc(T.relay_new_pc)}</button>
      <button type="button" class="small" data-new-server="${esc(r.name)}">${esc(T.relay_new_server)}</button>
      <button type="button" class="small" data-public="${esc(r.name)}">${esc(T.relay_public)}</button>
      <button type="button" class="small" data-env="${esc(r.name)}">${esc(T.relay_env)}</button>
      <button type="button" class="small" data-relay-edit="${esc(r.name)}">${esc(T.edit)}</button>
      <button type="button" class="small danger" data-relay-remove="${esc(r.name)}">${esc(T.remove)}</button></div>${body}${serversLine(r)}</div>`;
  }).join("") : `<p class="muted small">${esc(T.relay_none)}</p>`;
}

// The servers reached through a relay (0.2.50): their state only; each is
// on the list of servers above, read like any other.
function serversLine(r) {
  const list = Array.isArray(r.servers) ? r.servers : [];
  if (r.code || !list.length) return "";
  const names = list.map((s) => `<span class="${s.connected ? "ok" : "bad"}">${esc(fmt(s.connected ? T.srv_up : T.srv_down, s.id))}</span>`).join(", ");
  return `<p class="small">${fmt(esc(T.relay_servers), names)}</p>`;
}

const nsField = (name) => $("ns-form").elements.namedItem(name);
function openNewServer(relay) {
  $("ns-form").reset();
  $("ns-form").dataset.relay = relay;
  $("ns-title").textContent = fmt(T.ns_title, relay);
  $("ns-ask").hidden = false;
  $("ns-out").hidden = true;
  $("ns-go").hidden = false;
  $("ns-copy").hidden = true;
  $("ns-error").hidden = true;
  $("ns-line").value = "";
  $("ns-dialog").showModal();
}
$("ns-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const r = await call("/api/relays/server", { relay: $("ns-form").dataset.relay, id: nsField("id").value, allowlist: nsField("allowlist").value });
  if (!r.ok) { $("ns-error").textContent = r.data.error; $("ns-error").hidden = false; return; }
  $("ns-error").hidden = true;
  $("ns-ask").hidden = true;
  $("ns-out").hidden = false;
  $("ns-go").hidden = true;
  $("ns-copy").hidden = false;
  $("ns-line").value = r.data.lines.linux;
  $("ns-note").textContent = fmt(T.ns_note, r.data.url);
  $("ns-close").textContent = T.log_close;
  refresh();
});
$("ns-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("ns-line").value); $("ns-copy").textContent = T.env_copied; } catch (_) { $("ns-line").select(); }
});
$("ns-close").addEventListener("click", () => $("ns-dialog").close());
$("ns-dialog").addEventListener("close", () => { $("ns-line").value = ""; $("ns-copy").textContent = T.i_copy; $("ns-close").textContent = T.cancel; });

let envNow = null;
function showEnv(name) {
  const r = (state.relays || []).find((x) => x.name === name);
  const msg = (text, cls) => { $("env-msg").className = "small " + (cls || "muted"); $("env-msg").textContent = text; };
  $("env-box").hidden = false;
  msg("");
  const ids = pick.relay === name ? pick.ids : [];
  if (!r || !ids.length) { envNow = null; $("env-out").value = ""; $("env-note").className = "small warn"; $("env-note").textContent = T.env_pick; return; }
  const values = ids.map((id) => (r.invited || {})[id] || null);
  const unknown = ids.find((id, i) => !values[i]);
  const named = [...new Set(values.filter(Boolean))];
  if (named.length > 1) { envNow = null; $("env-out").value = ""; $("env-note").className = "small bad"; $("env-note").textContent = fmt(T.env_mixed, named.join(", ")); return; }
  const value = named[0] || "INTERNET_" + unknown.toUpperCase().replace(/[-.]/g, "_");
  const login = `${ids.join("+")}:{{kv.${value}}}@${r.proxy}`;
  const scheme = r.tls ? "https" : "http";
  envNow = { HTTPS_PROXY: `${scheme}://${login}`, HTTP_PROXY: `${scheme}://${login}`, PROXY_STATUS_URL: `${scheme}://${login}/status`, EGRESS_PROXY_URL: `${scheme}://${login}` };
  $("env-out").value = Object.entries(envNow).map(([k, v]) => `${k}=${v}`).join("\n");
  $("env-note").className = "small " + (unknown ? "warn" : "muted");
  $("env-note").textContent = fmt(T.env_note, ids.join(" → "), value) + (unknown ? " " + fmt(T.env_unknown, unknown, value) : "");
}
$("env-copy").addEventListener("click", async () => {
  if (!envNow) return;
  const text = JSON.stringify({ env: envNow }, null, 2);
  try { await navigator.clipboard.writeText(text); } catch (_) { $("env-out").value = text; $("env-out").select(); }
  $("env-msg").className = "small ok"; $("env-msg").textContent = T.env_copied;
});
// The real password, only on this explicit ask: the monitor puts it in, the
// page copies it and keeps nothing (envNow keeps {{kv.NAME}}).
for (const [id, json] of [["env-real-env", false], ["env-real-json", true]]) {
  $(id).addEventListener("click", async () => {
    if (!envNow || !confirm(fmt(T.env_real_confirm, pick.ids.join(" → ")))) return;
    const r = await call("/api/relays/env", { relay: pick.relay, ids: pick.ids });
    if (!r.ok) { $("env-msg").className = "small bad"; $("env-msg").textContent = r.data.error; return; }
    const env = Object.fromEntries(Object.keys(envNow).map((k) => [k, r.data.env[k]]));
    const text = json ? JSON.stringify({ env }, null, 2) : Object.entries(env).map(([k, v]) => `${k}=${v}`).join("\n");
    try { await navigator.clipboard.writeText(text); } catch (_) { $("env-out").value = text; $("env-out").select(); }
    $("env-msg").className = "small ok"; $("env-msg").textContent = T.env_real_copied;
  });
}
$("env-use").addEventListener("click", () => {
  if (!envNow) return;
  let request;
  try { request = JSON.parse($("push-request").value); } catch (e) { $("env-msg").className = "small bad"; $("env-msg").textContent = fmt(T.bad_json, e.message); return; }
  request.env = { ...(request.env || {}), ...envNow };
  $("push-request").value = JSON.stringify(request, null, 2);
  $("push-card").open = true;
  $("env-msg").className = "small ok"; $("env-msg").textContent = T.env_used;
});

document.addEventListener("click", async (event) => {
  const el = event.target.closest("button");
  if (!el) return;
  const d = el.dataset;
  if (d.pick) {
    if (pick.relay !== d.relay) { pick.relay = d.relay; pick.ids = []; }
    const i = pick.ids.indexOf(d.pick);
    if (i >= 0) pick.ids.splice(i, 1); else pick.ids.push(d.pick);
    renderRelays();
    if (!$("env-box").hidden) showEnv(d.relay);
  } else if (d.env) {
    showEnv(d.env);
  } else if (d.invite) {
    openInvite(d.invite);
  } else if (d.newServer) {
    openNewServer(d.newServer);
  } else if (d.relayEdit) {
    openRelay((state.relays || []).find((r) => r.name === d.relayEdit));
  } else if (d.relayRemove) {
    if (!confirm(fmt(T.relay_confirm_remove, d.relayRemove))) return;
    const r = await call("/api/relays/remove", { name: d.relayRemove });
    flash(r.ok ? "" : r.data.error, "bad");
    refresh();
  } else if (d.approve) {
    const value = "INTERNET_" + d.approve.toUpperCase().replace(/[-.]/g, "_");
    if (!confirm(fmt(T.pc_confirm_approve, d.approve, value))) return;
    const r = await call("/api/relays/approve", { relay: d.relay, id: d.approve });
    flash(r.ok ? "" : r.data.error, "bad");
    refresh();
  } else if (d.suspend || d.resume) {
    const id = d.suspend || d.resume;
    if (d.suspend && !confirm(fmt(T.pc_confirm_suspend, id))) return;
    const r = await call(d.suspend ? "/api/relays/suspend" : "/api/relays/resume", { relay: d.relay, id });
    if (!r.ok) flash(r.data.error, "bad");
    else if (!r.data.applied) flash(fmt(T.pc_not_applied, r.data.error || ""), "warn");
    refresh();
  } else if (d.public) {
    openPublic(d.public);
  } else if (d.forget) {
    if (!confirm(fmt(T.pc_confirm_forget, d.forget))) return;
    const r = await call("/api/relays/forget", { relay: d.relay, id: d.forget });
    if (!r.ok) flash(r.data.error, "bad");
    pick.ids = pick.ids.filter((id) => id !== d.forget);
    refresh();
  }
});

const relayField = (name) => $("relay-form").elements.namedItem(name);
function openRelay(relay) {
  $("relay-form").reset();
  $("relay-title").textContent = relay ? fmt(T.relay_edit_title, relay.name) : T.relay_add_title;
  relayField("name").value = relay ? relay.name : "";
  relayField("name").readOnly = !!relay;
  relayField("address").value = relay ? relay.address : "";
  relayField("proxy").value = relay ? relay.proxy : "";
  relayField("tls").checked = relay ? !!relay.tls : true;
  relayField("fingerprint").value = relay ? relay.fingerprint || "" : "";
  relayField("token").required = !relay;
  $("relay-token-note").textContent = relay ? T.token_keep : T.token_new;
  $("relay-join-note").textContent = relay && relay.has_join_token ? T.token_keep : T.token_new;
  $("relay-error").hidden = true;
  $("relay-dialog").showModal();
}
$("relay-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const r = await call("/api/relays", { name: relayField("name").value, address: relayField("address").value, token: relayField("token").value, proxy: relayField("proxy").value,
    tls: relayField("tls").checked, fingerprint: relayField("fingerprint").value, join_token: relayField("join_token").value });
  relayField("token").value = "";
  relayField("join_token").value = "";
  if (!r.ok) { $("relay-error").textContent = r.data.error; $("relay-error").hidden = false; return; }
  $("relay-dialog").close();
  $("relays-card").open = true;
  setTimeout(refresh, 800);
});
$("relay-cancel").addEventListener("click", () => { relayField("token").value = ""; relayField("join_token").value = ""; $("relay-dialog").close(); });
$("relay-add").addEventListener("click", () => openRelay(null));

// The line is kept only while the dialog is open, and shown once.
let invited = null;
const inviteField = (name) => $("invite-form").elements.namedItem(name);
function openInvite(relay) {
  invited = null;
  $("invite-form").reset();
  $("invite-form").dataset.relay = relay;
  $("invite-title").textContent = fmt(T.i_title, relay);
  const r = (state.relays || []).find((x) => x.name === relay);
  const groups = [...new Set(Object.values((r && r.invited) || {}).map((v) => v.replace(/^INTERNET_/, "").toLowerCase()))];
  $("invite-groups").innerHTML = groups.map((g) => `<option value="${esc(g)}">`).join("");
  $("invite-ask").hidden = false;
  $("invite-out").hidden = true;
  $("invite-once").hidden = false;
  $("invite-container").hidden = false;
  $("invite-go").hidden = false;
  $("invite-copy").hidden = true;
  $("invite-message").hidden = true;
  $("invite-error").hidden = true;
  $("invite-line").value = "";
  $("invite-dialog").showModal();
}
async function openPublic(relay) {
  const r = await call("/api/relays/public", { relay });
  if (!r.ok) { flash(r.data.error, "bad"); return; }
  openInvite(relay);
  invited = r.data;
  $("invite-title").textContent = fmt(T.i_public_title, relay);
  $("invite-ask").hidden = true;
  $("invite-out").hidden = false;
  $("invite-once").hidden = true;
  $("invite-container").hidden = true;
  $("invite-go").hidden = true;
  $("invite-copy").hidden = false;
  $("invite-message").hidden = false;
  $("invite-close").textContent = T.log_close;
  $("invite-note").textContent = T.i_public_note;
  paintInvite();
}
function paintInvite() {
  if (!invited) return;
  $("invite-line").value = invited.lines[inviteField("kind").value] || "";
  $("invite-message").hidden = inviteField("kind").value === "container";
}
$("invite-form").addEventListener("change", (e) => { if (e.target.name === "kind") paintInvite(); });
$("invite-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const r = await call("/api/relays/invite", { relay: $("invite-form").dataset.relay, id: inviteField("id").value, group: inviteField("group").value });
  if (!r.ok) { $("invite-error").textContent = r.data.error; $("invite-error").hidden = false; return; }
  invited = r.data;
  $("invite-error").hidden = true;
  $("invite-ask").hidden = true;
  $("invite-out").hidden = false;
  $("invite-go").hidden = true;
  $("invite-copy").hidden = false;
  $("invite-message").hidden = false;
  $("invite-close").textContent = T.log_close;
  $("invite-note").textContent = invited.reused ? fmt(T.i_reused, invited.group, invited.value) : fmt(T.i_new, invited.value);
  paintInvite();
  refresh();
});
$("invite-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("invite-line").value); $("invite-copy").textContent = T.env_copied; } catch (_) { $("invite-line").select(); }
});
// The line with what it does, how to pause it and the guide: for the
// client, or the client's AI assistant, to run it at the machine.
$("invite-message").addEventListener("click", async () => {
  const kind = inviteField("kind").value;
  let text = fmt(T.i_msg, T.i_where[kind] || "", $("invite-line").value);
  // A public line carries no password: no warning about sharing it.
  if (invited && !invited.id) text = text.slice(0, text.lastIndexOf("\n\n"));
  try { await navigator.clipboard.writeText(text); $("invite-message").textContent = T.env_copied; } catch (_) { $("invite-line").value = text; $("invite-line").select(); }
});
$("invite-close").addEventListener("click", () => $("invite-dialog").close());
$("invite-dialog").addEventListener("close", () => { invited = null; $("invite-line").value = ""; $("invite-copy").textContent = T.i_copy; $("invite-message").textContent = T.i_message; $("invite-close").textContent = T.cancel; });

$("lang").addEventListener("click", () => { store.set("monitor.lang", LANG === "pt" ? "en" : "pt"); location.reload(); });
$("read-fp").textContent = T.read_fp;
$("form-save").textContent = T.save;
$("form-cancel").textContent = T.cancel;
$("push-send").textContent = T.push_send;
$("local-load").textContent = T.local_load;
$("push-docs").textContent = T.push_docs;
$("push-docs").href = "/docs?lang=" + LANG + "#push";
$("relays-docs").href = "/docs?lang=" + LANG + "#relays";
$("push-request").value = JSON.stringify(EXAMPLE, null, 2);
for (const [id, key] of [["push-check", "check"], ["log-first-error", "log_first_error"], ["restore-open", "restore_open"], ["restore-go", "restore_go"], ["restore-cancel", "cancel"], ["snap-save", "export"], ["snap-cancel", "cancel"], ["ended-csv", "csv"], ["tpl-load", "tpl_load"], ["tpl-save", "tpl_save"], ["tpl-delete", "tpl_delete"], ["copy-curl", "copy_curl"], ["copy-n8n", "copy_n8n"], ["image-pull", "image_pull"], ["image-check", "image_check"], ["kv-save", "kv_save"], ["relay-add", "relay_add"], ["relays-docs", "relays_docs"], ["relay-save", "save"], ["relay-cancel", "cancel"], ["invite-go", "i_make"], ["invite-copy", "i_copy"], ["invite-message", "i_message"], ["invite-close", "cancel"], ["ns-go", "ns_make"], ["ns-copy", "i_copy"], ["ns-close", "cancel"], ["env-copy", "env_copy"], ["env-use", "env_use"], ["env-real-env", "env_real_env"], ["env-real-json", "env_real_json"], ["log-refresh", "log_refresh"], ["log-copy", "log_copy"], ["log-download", "log_download"], ["log-close", "log_close"]]) $(id).textContent = T[key];
$("ended-search").placeholder = T.f_search;
$("log-filter").placeholder = T.log_filter;
$("ended-failed").checked = endedPrefs.failed;
$("ended-limit").value = String(endedPrefs.limit);
paintNotify();
document.querySelectorAll("[data-t]").forEach((el) => { el.textContent = T[el.dataset.t]; });
refresh();
setInterval(refresh, 5000);
