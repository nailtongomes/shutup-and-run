//! The config editor. config.json is the source; these pages read it and
//! write it through the same validation as the CLI.

use super::*;

/// A key's name on the page, and one short line of help under its field.
pub(super) fn field_text(name: &str, lang: Lang) -> (&'static str, &'static str) {
    match name {
        "poll_url" => (
            lang.t("Poll URL", "URL de poll"),
            lang.t(
                "Where this computer asks for work, with its ?user= filter. The values of the filter are hidden here and kept when saved unchanged.",
                "Onde este computador pede trabalho, com o filtro ?user=. Os valores do filtro ficam ocultos aqui e são mantidos se salvos sem mudança.",
            ),
        ),
        "poll_interval_secs" => (
            lang.t("Poll interval, seconds", "Intervalo de poll, segundos"),
            lang.t("How often it asks for work: 30 or more.", "De quanto em quanto tempo pede trabalho: 30 ou mais."),
        ),
        "worker_name" => (
            lang.t("Machine name", "Nome da máquina"),
            lang.t("How this computer is named to the poll URL.", "Como este computador é chamado na URL de poll."),
        ),
        "max_slots" => (
            lang.t("Containers at once", "Containers ao mesmo tempo"),
            lang.t("How many jobs may run at the same time.", "Quantas tarefas podem rodar ao mesmo tempo."),
        ),
        "min_idle_secs" => (
            lang.t("Wait for the PC to be idle, seconds", "Esperar o PC ficar sem uso, segundos"),
            lang.t(
                "Windows: start a job only after nobody used the PC for this long. 0: at any time.",
                "Windows: só começar uma tarefa depois de o PC ficar sem uso por esse tempo. 0: a qualquer hora.",
            ),
        ),
        "lend_hours" => (
            lang.t("Lend only at these hours", "Emprestar só nestes horários"),
            lang.t(
                "Local time, like mon-fri 19-07; sat,sun. Outside them no new job starts. Empty: at any time.",
                "Hora local, como mon-fri 19-07; sat,sun. Fora deles nenhuma tarefa nova começa. Vazio: a qualquer hora.",
            ),
        ),
        "lend_on_metered" => (
            lang.t("Lend on a metered network too", "Emprestar também em rede limitada"),
            lang.t(
                "Windows: on a phone's hotspot or a mobile plan, jobs start and spend its data. Off: they wait for another network.",
                "Windows: no roteador do celular ou num plano móvel, as tarefas começam e gastam os dados dele. Desligado: esperam outra rede.",
            ),
        ),
        "lend_on_presenting" => (
            lang.t("Lend during a presentation or full screen too", "Emprestar também em apresentação ou tela cheia"),
            lang.t(
                "Windows: jobs start while a program is in full screen. For a machine no one sits at, such as a virtual machine. Off: they wait.",
                "Windows: as tarefas começam com um programa em tela cheia. Para uma máquina sem ninguém à frente, como uma máquina virtual. Desligado: esperam.",
            ),
        ),
        "allowlist" => (
            lang.t("Allowed images", "Imagens permitidas"),
            lang.t("One per line. A job with any other image is refused.", "Uma por linha. Uma tarefa com outra imagem é recusada."),
        ),
        "screen_view" => (
            lang.t("Show a running job's screen", "Mostrar a tela de uma tarefa rodando"),
            lang.t(
                "When a job's image serves noVNC on port 6080, the job lists link to its screen on this computer: to watch it, or to control it with the mouse and the keyboard. Whoever holds this machine's token reaches it too, through the API (the owner's monitor). You see what the job shows. noVNC has no password: another container on this computer reaches it too.",
                "Quando a imagem da tarefa serve noVNC na porta 6080, as listas de tarefas têm um link para a tela dela neste computador: para assistir, ou para controlar com mouse e teclado. Quem tem o token desta máquina também chega nela, pela API (o monitor do dono). Você vê o que a tarefa mostra. O noVNC não tem senha: outro container neste computador também chega nela.",
            ),
        ),
        "poll_any_image" => (
            lang.t("Run any image the poll URL sends", "Rodar qualquer imagem que a URL de poll mandar"),
            lang.t(
                "Skips the list above for jobs from the poll URL. Only for a poll URL you trust.",
                "Ignora a lista acima para tarefas da URL de poll. Só para uma URL de poll em que você confia.",
            ),
        ),
        "default_timeout_secs" => (
            lang.t("Job time limit, seconds", "Tempo limite da tarefa, segundos"),
            lang.t("Used when a job does not say how long it may run.", "Usado quando a tarefa não diz quanto tempo pode rodar."),
        ),
        "max_timeout_secs" => (
            lang.t("Longest time limit, seconds", "Maior tempo limite, segundos"),
            lang.t("The most a job may ask for.", "O máximo que uma tarefa pode pedir."),
        ),
        "resource_profile" => (
            lang.t("Resource profile", "Perfil de recursos"),
            lang.t(
                "shared-pc protects the person using this computer; server runs many jobs on a Linux machine that does nothing else; none gives jobs the whole machine.",
                "shared-pc protege quem usa este computador; server roda muitas tarefas num Linux que só faz isso; none dá a máquina inteira às tarefas.",
            ),
        ),
        "max_job_cpus" => (
            lang.t("CPUs per job", "CPUs por tarefa"),
            lang.t("Blank: the profile's default, shown in grey.", "Vazio: o padrão do perfil, em cinza."),
        ),
        "max_job_memory" => (
            lang.t("Memory per job", "Memória por tarefa"),
            lang.t("Like 2g or 512m.", "Como 2g ou 512m."),
        ),
        "min_free_memory" => (
            lang.t("Free memory a new job needs", "Memória livre que uma tarefa nova exige"),
            lang.t("Like 2g. 0: not checked.", "Como 2g. 0: não confere."),
        ),
        "min_free_disk" => (
            lang.t("Free disk a new job needs", "Disco livre que uma tarefa nova exige"),
            lang.t("Like 5g. 0: not checked.", "Como 5g. 0: não confere."),
        ),
        "max_starting" => (
            lang.t("Jobs starting at once", "Tarefas iniciando ao mesmo tempo"),
            lang.t(
                "The rest wait their turn, already accepted. 0: no limit.",
                "As outras esperam a vez, já aceitas. 0: sem limite.",
            ),
        ),
        "max_jobs_per_key" => (
            lang.t("Jobs at once per concurrency_key", "Tarefas ao mesmo tempo por concurrency_key"),
            lang.t(
                "Only for jobs that name a concurrency_key; one more is refused.",
                "Só para tarefas que dizem uma concurrency_key; mais uma é recusada.",
            ),
        ),
        "default_job_shm" => (
            lang.t("/dev/shm of each job", "/dev/shm de cada tarefa"),
            lang.t(
                "For a job that names no shm. Like 1g. 0: Docker's 64m.",
                "Para a tarefa que não diz shm. Como 1g. 0: os 64m do Docker.",
            ),
        ),
        "pull_policy" => (
            lang.t("Download the image", "Baixar a imagem"),
            lang.t(
                "always: every job asks the registry. missing: only when the image is not here. never: a job whose image is not here is refused.",
                "always: toda tarefa pergunta ao registro. missing: só quando a imagem não está aqui. never: a tarefa cuja imagem não está aqui é recusada.",
            ),
        ),
        "cleanup_hours" => (
            lang.t("When the server cleans up", "Quando o servidor faz a limpeza"),
            lang.t(
                "Like 01-02; 13-14, with jobs running too: stopped containers, unused images, old logs.",
                "Como 01-02; 13-14, mesmo com tarefas rodando: containers parados, imagens sem uso, logs antigos.",
            ),
        ),
        "container_log_limit" => (
            lang.t("Cut other containers' logs past", "Cortar o log de outros containers acima de"),
            lang.t(
                "For a container that sets no limit of its own. Its last 10 MB are kept for 7 days. 0: never.",
                "Para o container que não define limite próprio. Os últimos 10 MB ficam por 7 dias. 0: nunca.",
            ),
        ),
        "token" => (
            lang.t("API token", "Token da API"),
            lang.t("Blank keeps the one in use.", "Vazio mantém o atual."),
        ),
        "poll_token" => (
            lang.t("Poll token", "Token de poll"),
            lang.t(
                "Who this machine is to the poll URL. Blank keeps it.",
                "Quem esta máquina é para a URL de poll. Vazio mantém.",
            ),
        ),
        "reach" => (
            lang.t("Reached through the relay", "Alcançado pelo relay"),
            lang.t(
                "The sars:// line the monitor made: the monitor and your orchestrators reach this machine's API through your relay, with no public address. Blank keeps it.",
                "A linha sars:// que o monitor fez: o monitor e seus orquestradores chegam à API desta máquina pelo seu relay, sem endereço público. Vazio mantém.",
            ),
        ),
        "admin_user" => (lang.t("Admin user", "Usuário admin"), ""),
        "admin_password" => (
            lang.t("Admin password", "Senha admin"),
            lang.t("Blank keeps it.", "Vazio mantém."),
        ),
        _ => ("", ""),
    }
}

/// The sections of the settings forms, in order. A key in none of them
/// goes in the last one, so nothing a group has is left out.
pub(super) fn field_groups(lang: Lang) -> [(&'static str, &'static [&'static str]); 7] {
    [
        (
            lang.t("Where the work comes from", "De onde vem o trabalho"),
            &["poll_url", "poll_interval_secs", "worker_name"],
        ),
        (
            lang.t(
                "How much this computer lends",
                "Quanto este computador empresta",
            ),
            &[
                "max_slots",
                "min_idle_secs",
                "lend_hours",
                "lend_on_metered",
                "lend_on_presenting",
            ],
        ),
        (
            lang.t("Which images may run", "Quais imagens podem rodar"),
            &["allowlist", "poll_any_image"],
        ),
        (
            lang.t("Time limits", "Limites de tempo"),
            &["default_timeout_secs", "max_timeout_secs"],
        ),
        (
            lang.t("Resources of each job", "Recursos de cada tarefa"),
            &[
                "resource_profile",
                "max_job_cpus",
                "max_job_memory",
                "min_free_memory",
                "min_free_disk",
                "max_starting",
                "max_jobs_per_key",
                "default_job_shm",
                "pull_policy",
                "cleanup_hours",
                "container_log_limit",
            ],
        ),
        (
            lang.t("What this computer shows", "O que este computador mostra"),
            &["screen_view"],
        ),
        (
            lang.t("Tokens and the admin login", "Tokens e o login admin"),
            &[
                "token",
                "poll_token",
                "reach",
                "admin_user",
                "admin_password",
            ],
        ),
    ]
}

/// The form for the keys of one group, filled from the file.
/// What runs for a key the file does not set, as the grey text of its field.
pub(crate) fn in_force(name: &str, settings: &config::Settings) -> String {
    let size = |bytes: u64| match bytes {
        0 => "0".to_string(),
        bytes => format!("{}m", bytes / (1024 * 1024)),
    };
    match name {
        "poll_interval_secs" => settings.poll_interval.as_secs().to_string(),
        "resource_profile" => Limits::of(settings).profile,
        "max_job_cpus" => settings
            .max_job_cpus
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_string()),
        "max_job_memory" => settings
            .max_job_memory
            .map(size)
            .unwrap_or_else(|| "-".to_string()),
        "min_free_memory" => size(settings.min_free_memory),
        "min_free_disk" => size(settings.min_free_disk),
        "max_starting" => settings.max_starting.unwrap_or(0).to_string(),
        "max_jobs_per_key" => settings.max_jobs_per_key.to_string(),
        "default_job_shm" => settings
            .default_job_shm
            .map(size)
            .unwrap_or_else(|| "0".to_string()),
        "pull_policy" => settings.pull_policy.name().to_string(),
        "cleanup_hours" => settings
            .cleanup_hours
            .as_ref()
            .map(|hours| hours.text.clone())
            .unwrap_or_else(|| "-".to_string()),
        "container_log_limit" => size(settings.container_log_limit.unwrap_or(0)),
        _ => String::new(),
    }
}

pub(super) fn form(map: &JsonMap, group: OnPage, action: &str, lang: Lang) -> String {
    let running = config::Settings::from_json_map(map).ok();
    let locked = group == OnPage::Locked;
    let field = |key: &config::Key| -> String {
        let name = key.name;
        let (text, help) = field_text(name, lang);
        let value = map.get(name);
        let tag = if locked {
            format!(
                "<span class=\"tag\">{}</span>",
                lang.t("protected", "protegido")
            )
        } else {
            String::new()
        };
        let help = if help.is_empty() {
            String::new()
        } else {
            format!("<p class=\"help\" id=\"{name}-help\">{help}</p>")
        };
        let control = match key.kind {
            Kind::Bool => format!(
                "<label class=\"check\"><input type=\"checkbox\" name=\"{name}\"{}> <span>{text}{tag}</span></label>",
                if value.and_then(|v| v.as_bool()).unwrap_or(false) {
                    " checked"
                } else {
                    ""
                }
            ),
            Kind::List => format!(
                "<label for=\"{name}\">{text}{tag}</label><textarea id=\"{name}\" name=\"{name}\" rows=\"4\" aria-describedby=\"{name}-help\">{}</textarea>",
                escape(
                    &value
                        .and_then(|v| v.as_array())
                        .map(|list| list
                            .iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join("\n"))
                        .unwrap_or_default()
                )
            ),
            _ if key.secret => format!(
                "<label for=\"{name}\">{text}{tag}</label><input type=\"password\" id=\"{name}\" name=\"{name}\" autocomplete=\"new-password\" aria-describedby=\"{name}-help\">"
            ),
            kind => format!(
                "<label for=\"{name}\">{text}{tag}</label><input type=\"{}\" id=\"{name}\" name=\"{name}\" placeholder=\"{}\"{} value=\"{}\" aria-describedby=\"{name}-help\">",
                if kind == Kind::Int { "number" } else { "text" },
                escape(&running.as_ref().map(|s| in_force(name, s)).unwrap_or_default()),
                if name == "poll_interval_secs" {
                    format!(" min=\"{}\" max=\"3600\"", config::MIN_POLL_INTERVAL_SECS)
                } else {
                    String::new()
                },
                escape(&match value {
                    // The query pairs the machine with a person: masked.
                    // Saving it back unchanged keeps the URL (save_fields).
                    Some(serde_json::Value::String(s)) if name == "poll_url" => {
                        config::mask_query(s)
                    }
                    Some(serde_json::Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                    None => String::new(),
                })
            ),
        };
        format!(
            "<div class=\"field{}\">{control}{help}</div>",
            if locked { " locked" } else { "" }
        )
    };
    let keys: Vec<&config::Key> = config::KEYS.iter().filter(|k| k.page == group).collect();
    let mut placed: Vec<&str> = Vec::new();
    let mut sections = String::new();
    for (title, names) in field_groups(lang) {
        let fields: String = names
            .iter()
            .filter_map(|n| keys.iter().find(|k| k.name == *n))
            .map(|k| {
                placed.push(k.name);
                field(k)
            })
            .collect();
        if !fields.is_empty() {
            sections += &format!("<fieldset><legend>{title}</legend>{fields}</fieldset>");
        }
    }
    let rest: String = keys
        .iter()
        .filter(|k| !placed.contains(&k.name))
        .map(|k| field(k))
        .collect();
    if !rest.is_empty() {
        sections += &format!(
            "<fieldset><legend>{}</legend>{rest}</fieldset>",
            lang.t("Other", "Outros")
        );
    }
    format!(
        "<form method=\"post\" action=\"{action}\">{sections}<p><button class=\"primary\">{}</button></p></form>",
        lang.t("Save and apply", "Salvar e aplicar")
    )
}

pub(super) fn editor(path: &Path, group: OnPage, lang: Lang, error: Option<&str>) -> String {
    let (here, title, other) = match group {
        OnPage::Locked => (
            "/local/advanced",
            lang.t("Advanced settings", "Configuração avançada"),
            format!(
                "<a href=\"/local/config\">{}</a>",
                lang.t("Everyday settings", "Configuração do dia a dia")
            ),
        ),
        _ => (
            "/local/config",
            lang.t("Settings", "Configuração"),
            format!(
                "<a href=\"/local/advanced\">{}</a>",
                lang.t(
                    "Advanced settings (asks for the admin user and password)",
                    "Configuração avançada (pede o usuário e a senha admin)"
                )
            ),
        ),
    };
    let error = error
        .map(|e| {
            format!(
                "<section class=\"callout tone-bad\"><h2>{}</h2><p>{}</p></section>",
                lang.t("Not saved.", "Não foi salvo."),
                escape(e)
            )
        })
        .unwrap_or_default();
    let intro = if group == OnPage::Locked {
        format!(
            "<section class=\"callout tone-warn\"><p>{}</p></section>",
            lang.t(
                "These settings decide what this computer accepts and how much of it a job takes. A wrong value can let in an image nobody chose, or slow the PC down. Change one only when you know why.",
                "Estas configurações decidem o que este computador aceita e quanto dele uma tarefa usa. Um valor errado pode deixar entrar uma imagem que ninguém escolheu, ou deixar o PC lento. Mude só quando souber o porquê.",
            )
        )
    } else {
        String::new()
    };
    let body = match config::read_json(path) {
        Ok(map) => {
            let rows: String = config::masked(&map)
                .iter()
                .map(|(k, v)| {
                    format!(
                        "<tr><td><code>{}</code></td><td><code>{}</code></td></tr>",
                        escape(k),
                        escape(&v.to_string())
                    )
                })
                .collect();
            let more = if group == OnPage::Locked {
                format!(
                    "<p><a class=\"button\" href=\"/local/certificate\">{}</a></p>",
                    lang.t(
                        "Certificate (advanced, optional)",
                        "Certificado (avançado, opcional)"
                    )
                )
            } else {
                String::new()
            };
            format!(
                "{}{more}<details><summary>{}</summary><div class=\"scroll\"><table class=\"kv\">{rows}</table></div></details>\
                 <p class=\"note\">{}</p>",
                form(&map, group, here, lang),
                lang.t(
                    "The whole config file, secrets hidden",
                    "O arquivo de configuração inteiro, sem os segredos"
                ),
                lang.t(
                    "Saving restarts the service; running jobs are not stopped. An empty field goes back to its default. The other keys change with <code>shutup-and-run config set KEY VALUE</code>.",
                    "Salvar reinicia o serviço; as tarefas em execução não param. Campo vazio volta ao padrão. As outras chaves mudam com <code>shutup-and-run config set CHAVE VALOR</code>.",
                ),
            )
        }
        Err(err) => format!(
            "<p class=\"bad\">{}</p><p>{}</p>",
            escape(&err.0),
            lang.t(
                "Repair it with <code>shutup-and-run config reset</code>.",
                "Conserte com <code>shutup-and-run config reset</code>.",
            )
        ),
    };
    shell(
        lang,
        here,
        None,
        &format!(
            "<h1>{title}</h1>{error}{intro}{body}<p><a href=\"/\">{}</a> &middot; {other}</p>",
            lang.t("Back to status", "Voltar ao status")
        ),
    )
}

/// Put one group's form fields into the file. Only that group's keys are
/// read from the form, so the open form cannot carry a dangerous key.
pub(crate) fn save_fields(
    path: &Path,
    group: OnPage,
    form: &HashMap<String, String>,
) -> Result<(), String> {
    let mut map = config::read_json(path).map_err(|e| e.0)?;
    for key in config::KEYS.iter().filter(|k| k.page == group) {
        let raw = form.get(key.name).map(|v| v.trim());
        match (key.kind, raw) {
            (Kind::Bool, raw) => {
                map.insert(key.name.to_string(), serde_json::Value::Bool(raw.is_some()));
            }
            (_, None) => {}
            (Kind::List, Some(raw)) => {
                map.insert(
                    key.name.to_string(),
                    config::parse_value(key, raw).map_err(|e| e.0)?,
                );
            }
            // The poll URL is shown with its query masked. Sent back as it
            // was shown, it stays as it is.
            (_, Some(raw))
                if key.name == "poll_url"
                    && map
                        .get("poll_url")
                        .and_then(|v| v.as_str())
                        .map(config::mask_query)
                        == Some(raw.to_string()) => {}
            // Blank keeps a secret, and returns any other key to its default.
            (_, Some("")) if key.secret => {}
            (_, Some("")) => {
                map.remove(key.name);
            }
            (_, Some(raw)) => {
                map.insert(
                    key.name.to_string(),
                    config::parse_value(key, raw).map_err(|e| e.0)?,
                );
            }
        }
    }
    config::save_json(path, &map).map_err(|e| e.0)
}

/// `Authorization: Basic` against the admin user and password. It keeps a
/// curious person out of the dangerous keys. It is not strong and is not
/// meant to be: the person at the machine can read the file.
pub(super) fn admin(headers: &HeaderMap, launcher: &Launcher) -> bool {
    let settings = launcher.settings();
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|b64| {
            base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .ok()
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|pair| pair == format!("{}:{}", settings.admin_user, settings.admin_password))
}

pub(super) fn ask_login() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"shutup-and-run advanced settings\", charset=\"UTF-8\"",
        )],
        "admin user and password needed",
    )
        .into_response()
}

pub(super) fn not_editable(lang: Lang) -> Response {
    html(
        StatusCode::NOT_FOUND,
        shell(
            lang,
            "/",
            None,
            lang.t(
                "<p>This machine is set up with config.toml. The page edits config.json only.</p>",
                "<p>Esta máquina usa config.toml. A página só edita o config.json.</p>",
            ),
        ),
    )
}

pub(super) async fn config_page(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
) -> Response {
    edit_page(&launcher, &headers, OnPage::Open)
}

pub(super) async fn advanced_page(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
) -> Response {
    edit_page(&launcher, &headers, OnPage::Locked)
}

pub(super) fn edit_page(launcher: &Launcher, headers: &HeaderMap, group: OnPage) -> Response {
    let lang = lang_of(headers, &launcher.settings().language);
    let Some(path) = &launcher.settings().config_json else {
        return not_editable(lang);
    };
    if group == OnPage::Locked && !admin(headers, launcher) {
        return ask_login();
    }
    html(StatusCode::OK, editor(path, group, lang, None))
}

pub(super) async fn config_save(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    save_page(&launcher, &headers, OnPage::Open, &form)
}

pub(super) async fn advanced_save(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    save_page(&launcher, &headers, OnPage::Locked, &form)
}

pub(super) fn save_page(
    launcher: &Launcher,
    headers: &HeaderMap,
    group: OnPage,
    form: &HashMap<String, String>,
) -> Response {
    let lang = lang_of(headers, &launcher.settings().language);
    let Some(path) = &launcher.settings().config_json else {
        return not_editable(lang);
    };
    if group == OnPage::Locked && !admin(headers, launcher) {
        return ask_login();
    }
    if let Err(error) = save_fields(path, group, form) {
        return html(
            StatusCode::BAD_REQUEST,
            editor(path, group, lang, Some(&error)),
        );
    }
    // Answer first, then restart: the page below reloads into the new service.
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        request_restart();
    });
    html(
        StatusCode::OK,
        shell(
            lang,
            "/",
            Some((4, "/")),
            lang.t(
                "<section class=\"hero tone-ok\"><h1 class=\"state\">Saved.</h1><p class=\"sub\">The service is restarting on the new settings. This page goes back to the status in a few seconds.</p></section>",
                "<section class=\"hero tone-ok\"><h1 class=\"state\">Salvo.</h1><p class=\"sub\">O serviço está reiniciando com a nova configuração. Esta página volta ao status em alguns segundos.</p></section>",
            ),
        ),
    )
}
