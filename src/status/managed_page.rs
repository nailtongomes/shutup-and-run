//! Managed containers. The list and its start, stop, enable and disable are
//! for the person at the machine, like the pause. What a container is, and
//! the mode of the machine, are behind the admin login, like the other
//! dangerous settings. A secret's value is never sent to the browser.

use super::*;

pub(super) const MANAGED_FIELDS: &[&str] = &[
    "name",
    "image",
    "command",
    "env",
    "secrets",
    "cpu",
    "memory",
    "shm",
    "timeout_secs",
    "policy",
    "interval_secs",
    "enabled",
];

pub(super) fn managed_state(view: &crate::managed::View, now: i64, lang: Lang) -> String {
    let wait = |at: Option<i64>| ago(at.unwrap_or(now).saturating_sub(now));
    let state = match view.state {
        "running" => lang.t("running", "rodando").to_string(),
        "starting" => lang.t("starting", "iniciando").to_string(),
        "scheduled" => format!(
            "{} {}",
            lang.t("next run in", "próxima execução em"),
            wait(view.next_start_at)
        ),
        "backoff" => format!(
            "<span class=\"bad\">{}</span>: {} {}",
            lang.t("it keeps ending early", "está terminando cedo demais"),
            lang.t("next try in", "nova tentativa em"),
            wait(view.next_start_at)
        ),
        "waiting" => format!(
            "<span class=\"bad\">{}</span>: {}",
            lang.t("waiting", "esperando"),
            escape(view.note.as_deref().unwrap_or(""))
        ),
        "needs_secret" => format!(
            "<span class=\"bad\">{}</span>: {}",
            lang.t("a secret has no value", "falta o valor de um segredo"),
            escape(&view.secrets_missing.join(", "))
        ),
        "stopped" => lang
            .t("stopped by a person", "parado por uma pessoa")
            .to_string(),
        "idle" => lang
            .t("ready: runs when started", "pronto: roda ao iniciar")
            .to_string(),
        "disabled" => lang.t("disabled", "desativado").to_string(),
        _ => lang
            .t("managed mode is off", "modo gerenciado desligado")
            .to_string(),
    };
    if view.failures > 0 {
        format!(
            "{state}<br><small>{}: {}</small>",
            lang.t("failures in a row", "falhas seguidas"),
            view.failures
        )
    } else {
        state
    }
}

/// A running job's two links to its screen, on the screen's own listener:
/// to watch it, and to use its mouse and keyboard.
pub(super) fn screen_links(id: &str, lang: Lang) -> Option<String> {
    let view = crate::screen::link(id, false)?;
    let control = crate::screen::link(id, true)?;
    Some(format!(
        "<a href=\"{view}\" target=\"_blank\" rel=\"noopener\"><b>{see}</b></a> &middot; \
         <a href=\"{control}\" target=\"_blank\" rel=\"noopener\">{take}</a>",
        view = escape(&view),
        control = escape(&control),
        see = lang.t("View screen", "Ver tela"),
        take = lang.t("Control", "Controlar"),
    ))
}

/// The list. `note` is the answer to the last button.
pub(crate) fn managed_view(
    mode: bool,
    views: &[crate::managed::View],
    screens: &std::collections::HashSet<String>,
    now: i64,
    lang: Lang,
    note: Option<(bool, &str)>,
) -> String {
    let button = |name: &str, action: &str, label: &str| {
        format!(
            "<form method=\"post\" action=\"/local/managed\" class=\"inline\">\
             <input type=\"hidden\" name=\"name\" value=\"{}\">\
             <button name=\"action\" value=\"{action}\">{label}</button></form> ",
            escape(name)
        )
    };
    let mut rows = String::new();
    for view in views {
        let d = &view.definition;
        let policy = match (d.policy, d.interval_secs) {
            (crate::managed::Policy::Interval, Some(secs)) => {
                format!("{} {}", lang.t("every", "a cada"), ago(secs as i64))
            }
            (crate::managed::Policy::Always, _) => {
                lang.t("always running", "sempre rodando").to_string()
            }
            _ => lang
                .t("once, when started", "uma vez, ao iniciar")
                .to_string(),
        };
        let last = match &view.last {
            Some(job) => format!(
                "{} &middot; {}",
                crate::jobs::status_of(job),
                ago(now.saturating_sub(job.ended_at.unwrap_or(job.started_at)))
            ),
            None => lang.t("never ran", "nunca rodou").to_string(),
        };
        let mut controls = String::new();
        if let Some(screen) = view
            .running_job
            .as_ref()
            .filter(|id| screens.contains(*id))
            .and_then(|id| screen_links(id, lang))
        {
            controls += &screen;
            controls += " ";
        }
        if view.running_job.is_some() {
            controls += &button(&d.name, "stop", lang.t("Stop", "Parar"));
        } else if view.enabled && mode {
            controls += &button(&d.name, "start", lang.t("Start now", "Iniciar agora"));
        }
        controls += &if view.enabled {
            button(&d.name, "disable", lang.t("Disable", "Desativar"))
        } else {
            button(&d.name, "enable", lang.t("Enable", "Ativar"))
        };
        rows += &format!(
            "<tr><td><b>{name}</b><br><small><code>{image}</code></small></td><td>{policy}</td>\
             <td>{state}</td><td>{last}</td><td>{controls}\
             <a href=\"/local/managed/edit?name={name}\">{edit}</a></td></tr>",
            name = escape(&d.name),
            image = escape(&d.image),
            state = managed_state(view, now, lang),
            edit = lang.t("Edit", "Editar"),
        );
    }
    let table = if views.is_empty() {
        format!(
            "<p>{}</p>",
            lang.t(
                "No managed container yet.",
                "Nenhum container gerenciado ainda."
            )
        )
    } else {
        format!(
            "<div class=\"scroll\"><table><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th></th></tr>{rows}</table></div>",
            lang.t("Container", "Container"),
            lang.t("Runs", "Roda"),
            lang.t("State", "Estado"),
            lang.t("Last run", "Última execução"),
        )
    };
    let mode_text = if mode {
        lang.t(
            "<b>Managed mode is ON.</b> This worker starts the containers below by itself. It takes no job from the poll URL and none from the API.",
            "<b>O modo gerenciado está LIGADO.</b> Este worker inicia sozinho os containers abaixo. Não pega tarefa da URL de poll nem da API.",
        )
    } else {
        lang.t(
            "<b>Managed mode is OFF.</b> This worker takes jobs from the poll URL and the API, and starts none of the containers below.",
            "<b>O modo gerenciado está DESLIGADO.</b> Este worker pega tarefas da URL de poll e da API, e não inicia nenhum dos containers abaixo.",
        )
    };
    let (mode_action, mode_label) = if mode {
        (
            "mode_off",
            lang.t("Turn managed mode off", "Desligar o modo gerenciado"),
        )
    } else {
        (
            "mode_on",
            lang.t("Turn managed mode on", "Ligar o modo gerenciado"),
        )
    };
    let note = note
        .map(|(ok, text)| {
            format!(
                "<p class=\"callout tone-{}\"><b>{}</b></p>",
                if ok { "ok" } else { "bad" },
                escape(text)
            )
        })
        .unwrap_or_default();
    let body = format!(
        "<h1>{title}</h1>{note}<section class=\"hero tone-{mode_tone}\"><p class=\"sub\">{mode_text}</p>\
         <form method=\"post\" action=\"/local/managed\"><p>\
         <button name=\"action\" value=\"{mode_action}\">{mode_label}</button> <small>{mode_note}</small></p></form></section>\
         {table}<p><a class=\"button\" href=\"/local/managed/edit\">{new}</a> <small>{admin}</small></p>\
         <p class=\"note\">{rules} <a href=\"/\">{back}</a></p>",
        mode_tone = if mode { "busy" } else { "ok" },
        back = lang.t("Status", "Status"),
        title = lang.t("Managed containers", "Containers gerenciados"),
        mode_note = lang.t(
            "Admin login. Only while nothing is running.",
            "Login de administrador. Só quando nada está rodando.",
        ),
        new = lang.t("New managed container", "Novo container gerenciado"),
        admin = lang.t("(admin login)", "(login de administrador)"),
        rules = lang.t(
            "Stop ends the container now, and it stays stopped until someone starts it. Disable starts nothing new: a run in progress finishes. Every run obeys this machine's allowlist, slots, limits and safety checks; when the machine is short of memory or in use, a start waits.",
            "Parar encerra o container agora, e ele fica parado até alguém iniciar. Desativar não inicia mais nada: a execução em andamento termina. Toda execução obedece à allowlist, aos slots, aos limites e às checagens de segurança desta máquina; se faltar memória ou a máquina estiver em uso, o início espera.",
        ),
    );
    shell(lang, "/local/managed", Some((10, "/local/managed")), &body)
}

pub(super) async fn managed_list(
    launcher: &Launcher,
    lang: Lang,
    status: StatusCode,
    note: Option<(bool, &str)>,
) -> Response {
    let now = launcher.now();
    match crate::managed::views(launcher.store(), now) {
        Ok((mode, views)) => {
            let running = views.iter().filter_map(|v| v.running_job.clone()).collect();
            let screens = crate::screen::available(launcher, running).await;
            html(
                status,
                managed_view(mode, &views, &screens, now, lang, note),
            )
        }
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

pub(super) async fn managed_page(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
) -> Response {
    let lang = lang_of(&headers, &launcher.settings().language);
    managed_list(&launcher, lang, StatusCode::OK, None).await
}

pub(super) fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// The editor's fields as a definition. A secret line is `NAME=value` to
/// set it, or `NAME` alone to keep the value this machine has.
pub(crate) fn managed_input(
    form: &HashMap<String, String>,
) -> Result<crate::managed::Input, String> {
    let field = |name: &str| form.get(name).map(|v| v.trim()).unwrap_or("");
    let optional = |name: &str| Some(field(name).to_string()).filter(|v| !v.is_empty());
    let number = |name: &str| -> Result<Option<u64>, String> {
        match field(name) {
            "" => Ok(None),
            text => text
                .parse()
                .map(Some)
                .map_err(|_| format!("{name} must be a whole number")),
        }
    };
    let mut env = std::collections::BTreeMap::new();
    for line in lines(field("env")) {
        let (key, value) = line.split_once('=').ok_or_else(|| {
            format!(
                "env: `{}` is not NAME=value",
                line.chars().take(40).collect::<String>()
            )
        })?;
        env.insert(key.trim().to_string(), value.to_string());
    }
    let mut secret_env = std::collections::BTreeMap::new();
    for line in lines(field("secrets")) {
        match line.split_once('=') {
            Some((key, value)) => {
                secret_env.insert(key.trim().to_string(), Some(value.to_string()))
            }
            None => secret_env.insert(line.to_string(), None),
        };
    }
    let command: Vec<String> = lines(field("command")).map(str::to_string).collect();
    Ok(crate::managed::Input {
        name: field("name").to_string(),
        image: field("image").to_string(),
        command: Some(command).filter(|c| !c.is_empty()),
        env,
        secret_env,
        cpu: match field("cpu") {
            "" => None,
            text => Some(
                text.replace(',', ".")
                    .parse()
                    .map_err(|_| "cpu must be a number".to_string())?,
            ),
        },
        memory: optional("memory"),
        shm: optional("shm"),
        timeout_secs: number("timeout_secs")?,
        policy: match field("policy") {
            "once" => crate::managed::Policy::Once,
            "interval" => crate::managed::Policy::Interval,
            "always" => crate::managed::Policy::Always,
            _ => return Err("policy must be once, interval or always".to_string()),
        },
        interval_secs: number("interval_secs")?,
        enabled: form.contains_key("enabled"),
    })
}

/// A stored definition as the editor's fields. Secrets by name only.
pub(super) fn managed_fields(
    definition: &crate::managed::Definition,
    enabled: bool,
) -> HashMap<String, String> {
    let text = |value: Option<String>| value.unwrap_or_default();
    let mut fields = HashMap::from([
        ("name".to_string(), definition.name.clone()),
        ("image".to_string(), definition.image.clone()),
        (
            "command".to_string(),
            definition.command.clone().unwrap_or_default().join("\n"),
        ),
        (
            "env".to_string(),
            definition
                .env
                .iter()
                .map(|(k, v)| format!("{k}={v}\n"))
                .collect(),
        ),
        ("secrets".to_string(), definition.secret_env.join("\n")),
        (
            "cpu".to_string(),
            text(definition.cpu.map(|c| c.to_string())),
        ),
        ("memory".to_string(), text(definition.memory.clone())),
        ("shm".to_string(), text(definition.shm.clone())),
        (
            "timeout_secs".to_string(),
            text(definition.timeout_secs.map(|t| t.to_string())),
        ),
        ("policy".to_string(), definition.policy.name().to_string()),
        (
            "interval_secs".to_string(),
            text(definition.interval_secs.map(|t| t.to_string())),
        ),
    ]);
    if enabled {
        fields.insert("enabled".to_string(), "on".to_string());
    }
    fields
}

/// The editor. `existing` fixes the name. On an error the fields come back
/// as they were typed, except the secret values: those are typed again.
pub(crate) fn managed_editor(
    fields: &HashMap<String, String>,
    existing: bool,
    limits: &Limits,
    lang: Lang,
    error: Option<&str>,
) -> String {
    let value = |name: &str| escape(fields.get(name).map(String::as_str).unwrap_or(""));
    let input = |name: &str, label: &str, hint: &str, extra: &str| {
        format!(
            "<label for=\"{name}\">{label}</label>\
             <input type=\"text\" id=\"{name}\" name=\"{name}\" value=\"{}\" {extra}>\
             <small>{hint}</small>",
            value(name)
        )
    };
    let area = |name: &str, label: &str, hint: &str, text: String| {
        format!(
            "<label for=\"{name}\">{label}</label>\
             <textarea id=\"{name}\" name=\"{name}\" rows=\"4\" spellcheck=\"false\" autocomplete=\"off\">{text}</textarea>\
             <small>{hint}</small>"
        )
    };
    // Only the names go back to the browser, whatever was typed.
    let secret_names: String = lines(fields.get("secrets").map(String::as_str).unwrap_or(""))
        .map(|line| format!("{}\n", escape(line.split('=').next().unwrap_or("").trim())))
        .collect();
    let policy = fields
        .get("policy")
        .map(String::as_str)
        .unwrap_or("interval");
    let option = |name: &str, label: &str| {
        format!(
            "<option value=\"{name}\"{}>{label}</option>",
            if policy == name { " selected" } else { "" }
        )
    };
    let per_job = |value: Option<String>| {
        value.unwrap_or_else(|| lang.t("no limit", "sem limite").to_string())
    };
    let error = error
        .map(|e| {
            format!(
                "<p class=\"bad\"><b>{}</b> {}</p>",
                lang.t("Not saved.", "Não salvo."),
                escape(e)
            )
        })
        .unwrap_or_default();
    let delete = if existing {
        format!(
            "<form method=\"post\" action=\"/local/managed\"><input type=\"hidden\" name=\"name\" value=\"{}\">\
             <p><button name=\"action\" value=\"delete\">{}</button></p></form>",
            value("name"),
            lang.t("Remove this container", "Remover este container"),
        )
    } else {
        String::new()
    };
    let body = format!(
        "<p><a href=\"/local/managed\">&larr; {back}</a></p><h1>{title}</h1>{error}\
         <form method=\"post\" action=\"/local/managed\">\
         <input type=\"hidden\" name=\"action\" value=\"save\">\
         {name}{image}{command}{env}{secrets}{cpu}{memory}{shm}{timeout}\
         <label for=\"policy\">{t_policy}</label><select id=\"policy\" name=\"policy\">{once}{interval}{always}</select>\
         <small>{policy_hint}</small>{interval_secs}\
         <label class=\"check\"><input type=\"checkbox\" name=\"enabled\"{checked}> {t_enabled}</label>\
         <p><button class=\"primary\">{save}</button></p></form>{delete}",
        back = lang.t("Managed containers", "Containers gerenciados"),
        title = if existing {
            lang.t("Edit managed container", "Editar container gerenciado")
        } else {
            lang.t("New managed container", "Novo container gerenciado")
        },
        name = input(
            "name",
            lang.t("Name", "Nome"),
            lang.t(
                "Lowercase letters, digits, - and _. It cannot be changed later.",
                "Letras minúsculas, dígitos, - e _. Não pode ser mudado depois.",
            ),
            if existing { "readonly" } else { "" },
        ),
        image = input(
            "image",
            lang.t("Image", "Imagem"),
            lang.t(
                "Must be in this machine's allowlist.",
                "Precisa estar na allowlist desta máquina.",
            ),
            "",
        ),
        command = area(
            "command",
            lang.t("Command (optional)", "Comando (opcional)"),
            lang.t(
                "One argument per line. Empty: the image's own command.",
                "Um argumento por linha. Vazio: o comando da própria imagem.",
            ),
            value("command"),
        ),
        env = area(
            "env",
            lang.t("Environment", "Variáveis de ambiente"),
            lang.t(
                "One NAME=value per line. Not for passwords or tokens: use the next box.",
                "Um NOME=valor por linha. Não para senhas ou tokens: use a caixa seguinte.",
            ),
            value("env"),
        ),
        secrets = area(
            "secrets",
            lang.t("Secret environment", "Variáveis secretas"),
            lang.t(
                "NAME=value sets a secret. A NAME alone keeps the value this machine already has. A stored value is never shown again, here or anywhere.",
                "NOME=valor define um segredo. Só o NOME mantém o valor que esta máquina já tem. Um valor guardado nunca é mostrado de novo, aqui ou em outro lugar.",
            ),
            secret_names,
        ),
        cpu = input(
            "cpu",
            lang.t("CPUs", "CPUs"),
            &format!(
                "{} {}",
                lang.t("Empty: this machine's limit per job,", "Vazio: o limite desta máquina por tarefa,"),
                per_job(limits.max_job_cpus.map(|c| c.to_string()))
            ),
            "",
        ),
        memory = input(
            "memory",
            lang.t("Memory", "Memória"),
            &format!(
                "{} {}",
                lang.t("Like 2g. Empty: this machine's limit per job,", "Como 2g. Vazio: o limite desta máquina por tarefa,"),
                per_job(limits.max_job_memory_bytes.map(crate::resources::human))
            ),
            "",
        ),
        shm = input(
            "shm",
            lang.t("Shared memory (/dev/shm)", "Memória compartilhada (/dev/shm)"),
            lang.t(
                "Like 2g. A browser needs it. Empty: Docker's 64 MiB.",
                "Como 2g. Um navegador precisa. Vazio: os 64 MiB do Docker.",
            ),
            "",
        ),
        timeout = input(
            "timeout_secs",
            lang.t("Time limit of one run, in seconds", "Tempo limite de uma execução, em segundos"),
            lang.t(
                "A run that passes it is stopped. Empty: this machine's default; for \"always\", the longest this machine allows, after which the container is started again.",
                "A execução que passa disso é encerrada. Vazio: o padrão desta máquina; para \"sempre\", o maior que esta máquina permite, e depois o container é iniciado de novo.",
            ),
            "inputmode=\"numeric\"",
        ),
        t_policy = lang.t("When it runs", "Quando roda"),
        once = option("once", lang.t("Once, when someone starts it", "Uma vez, quando alguém inicia")),
        interval = option("interval", lang.t("Again every interval", "De novo a cada intervalo")),
        always = option("always", lang.t("Always running", "Sempre rodando")),
        policy_hint = lang.t(
            "Interval: start to start, never two at a time; a run still going when the next is due is followed by it, not joined. Always: started again whenever it ends, after a wait that grows from 30 s to 15 min while it keeps ending in under a minute.",
            "Intervalo: de início a início, nunca dois ao mesmo tempo; se a execução ainda não acabou quando chega a hora, a próxima vem depois dela. Sempre: iniciado de novo toda vez que termina, depois de uma espera que cresce de 30 s a 15 min enquanto ele terminar em menos de um minuto.",
        ),
        interval_secs = input(
            "interval_secs",
            lang.t("Interval, in seconds", "Intervalo, em segundos"),
            lang.t("Only for the interval. 60 or more.", "Só para o intervalo. 60 ou mais."),
            "inputmode=\"numeric\"",
        ),
        checked = if fields.contains_key("enabled") { " checked" } else { "" },
        t_enabled = lang.t(
            "Enabled: the worker may start it (in managed mode)",
            "Ativado: o worker pode iniciar (no modo gerenciado)",
        ),
        save = lang.t("Save", "Salvar"),
    );
    shell(lang, "/local/managed", None, &body)
}

/// The editor of a stored definition, as the admin gets it.
#[cfg(test)]
pub(crate) fn managed_editor_for_test(definition: &crate::managed::Definition) -> String {
    managed_editor(
        &managed_fields(definition, true),
        true,
        &Limits::default(),
        Lang::En,
        None,
    )
}

pub(super) async fn managed_edit(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let lang = lang_of(&headers, &launcher.settings().language);
    if !admin(&headers, &launcher) {
        return ask_login();
    }
    let limits = Limits::of(launcher.settings());
    let stored = query
        .get("name")
        .and_then(|name| launcher.store().managed_row(name).ok().flatten())
        .and_then(|row| {
            let definition = serde_json::from_str(&row.spec).ok()?;
            Some(managed_fields(&definition, row.enabled))
        });
    let fresh = HashMap::from([("policy".to_string(), "interval".to_string())]);
    html(
        StatusCode::OK,
        managed_editor(
            stored.as_ref().unwrap_or(&fresh),
            stored.is_some(),
            &limits,
            lang,
            None,
        ),
    )
}

pub(super) async fn managed_save(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let lang = lang_of(&headers, &launcher.settings().language);
    let store = launcher.store().clone();
    let action = form.get("action").map(String::as_str).unwrap_or("");
    let name = form.get("name").map(String::as_str).unwrap_or("");
    if matches!(action, "mode_on" | "mode_off" | "save" | "delete") && !admin(&headers, &launcher) {
        return ask_login();
    }
    let done: Result<(), crate::managed::Failure> = match action {
        "start" => crate::managed::start(&store, name).map(|_| ()),
        "stop" => crate::managed::stop(&store, name).map(|_| ()),
        "enable" => crate::managed::set_enabled(&store, name, true),
        "disable" => crate::managed::set_enabled(&store, name, false),
        "delete" => crate::managed::remove(&store, name),
        "mode_on" | "mode_off" => match launcher.set_managed_mode(action == "mode_on").await {
            Ok(true) => Ok(()),
            Ok(false) => Err(crate::managed::busy(
                store.running_ids().map(|ids| ids.len()).unwrap_or(0),
            )),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
        "save" => {
            let saved = managed_input(&form)
                .map_err(|message| crate::managed::Failure {
                    code: "MANAGED_INVALID",
                    message,
                })
                .and_then(|input| crate::managed::save(&store, launcher.settings(), input));
            if let Err(failure) = saved {
                let existing = store.managed_row(name).ok().flatten().is_some();
                let mut typed = form.clone();
                typed.retain(|key, _| MANAGED_FIELDS.contains(&key.as_str()));
                return html(
                    StatusCode::BAD_REQUEST,
                    managed_editor(
                        &typed,
                        existing,
                        &Limits::of(launcher.settings()),
                        lang,
                        Some(&failure.message),
                    ),
                );
            }
            Ok(())
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    launcher.managed_changed.notify_one();
    match done {
        Ok(()) => Redirect::to("/local/managed").into_response(),
        Err(failure) => {
            let hint = crate::hints::hint_in(
                failure.code,
                match lang {
                    Lang::En => crate::hints::Lang::En,
                    Lang::Pt => crate::hints::Lang::Pt,
                },
            );
            let status = if failure.code == "MANAGED_BUSY" {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            let text = format!("{}. {hint}", failure.message.trim_end_matches('.'));
            managed_list(&launcher, lang, status, Some((false, &text))).await
        }
    }
}
