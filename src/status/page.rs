//! The status page itself, from what it is given to show.

use super::*;

pub(crate) struct View<'a> {
    pub lang: Lang,
    pub worker: &'a str,
    pub os: &'a str,
    /// Used and total. None when Docker did not answer.
    pub slots: Option<(usize, usize)>,
    pub draining: bool,
    /// A pause for a while ends by itself then.
    pub paused_until: Option<i64>,
    pub last: Option<&'a JobRecord>,
    pub polls: bool,
    pub poll_error: Option<&'a str>,
    pub warning: Option<&'a str>,
    /// The config is config.json, so the page can edit it.
    pub editable: bool,
    /// The "Computer resources" section. None leaves it out.
    pub computer: Option<&'a Computer>,
    pub limits: Option<&'a Limits>,
    pub waiting_for: Option<&'a str>,
    /// What stands between this computer and a new job. None leaves it out.
    pub safety: Option<&'a crate::safety::Report>,
    /// Managed mode, and how many managed containers run, of how many.
    pub managed: Option<(bool, usize, usize)>,
    /// When the poll URL was last asked, and how it answered.
    pub last_poll: Option<(i64, &'static str)>,
    /// The last jobs, newest first, and the size of each one's log.
    pub recent: &'a [(JobRecord, Option<u64>)],
    /// Managed containers that cannot start: a secret has no value.
    pub needs_secret: Vec<(String, String)>,
    /// The running jobs whose screen the page can show (`src/screen.rs`).
    pub screens: std::collections::HashSet<String>,
    /// What memory keeps from starting, and how long it did.
    pub memory: Option<&'a crate::memory::View>,
    /// The programs holding the most of the PC's memory, while it is tight.
    pub programs: &'a [crate::memory::Program],
}

/// The one stylesheet of the local page. Embedded, no font, no script of
/// its own: the page works with no network. Colours follow the system's
/// light or dark theme. A surface is set apart by a step in tone; lines are
/// only where a table or a field needs them.
pub(super) const PAGE_CSS: &str = "\
:root{color-scheme:light dark;--bg:#f3f3f1;--surface:#fff;--sunk:#e6e6e3;--ink:#16181b;--muted:#4b5058;\
--line:#d3d3cf;--btn:#16181b;--btn-ink:#fff;--focus:#0a5bb0;\
--ok:#0d6a33;--ok-bg:#dff1e5;--busy:#0a5bb0;--busy-bg:#dfebf8;--warn:#7a4f00;--warn-bg:#fbedcf;--bad:#a5121d;--bad-bg:#fbe2e2}\
@media (prefers-color-scheme:dark){:root{--bg:#111316;--surface:#1a1d21;--sunk:#262a30;--ink:#eceef1;--muted:#b3b8bf;\
--line:#383d44;--btn:#eceef1;--btn-ink:#111316;--focus:#8ec3f6;\
--ok:#82d9a3;--ok-bg:#15301f;--busy:#8ec3f6;--busy-bg:#142739;--warn:#f0c46c;--warn-bg:#352811;--bad:#ff9d9d;--bad-bg:#3b1619}}\
*{box-sizing:border-box}html{-webkit-text-size-adjust:100%}\
body{margin:0;background:var(--bg);color:var(--ink);font:16px/1.55 system-ui,-apple-system,\"Segoe UI\",Roboto,\"Noto Sans\",sans-serif}\
a{color:inherit;text-underline-offset:.18em}\
:focus-visible{outline:3px solid var(--focus);outline-offset:2px}\
.bar{display:flex;flex-wrap:wrap;align-items:center;gap:.4rem 1.4rem;padding:.8rem max(1.25rem,calc((100% - 64rem)/2));background:var(--surface)}\
.brand{font-weight:750;font-size:1.05rem;text-decoration:none;margin-right:auto}\
.brand span{font-weight:400;color:var(--muted);margin-left:.35em}\
.bar nav{display:flex;flex-wrap:wrap;gap:.2rem 1.1rem}@media (max-width:40rem){.brand{width:100%}}\
.bar nav a{text-decoration:none;padding:.2rem 0;border-bottom:2px solid transparent}\
.bar nav a:hover{border-bottom-color:var(--line)}\
.bar nav a[aria-current]{border-bottom-color:currentColor;font-weight:650}\
main{max-width:64rem;margin:0 auto;padding:1.75rem 1.25rem 3rem}\
h1{font-size:1.9rem;line-height:1.15;letter-spacing:-.015em;margin:0 0 1rem}\
h2{font-size:1.25rem;line-height:1.25;margin:2.5rem 0 .8rem}\
h3{font-size:1.05rem;margin:1.5rem 0 .4rem}\
p{margin:.6rem 0}ul{margin:.5rem 0;padding-left:1.25rem}li{margin:.25rem 0}\
small,.muted{color:var(--muted)}small{font-size:.875rem}\
.bad{color:var(--bad)}\
code{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:.875em;overflow-wrap:anywhere}\
pre{white-space:pre-wrap;background:var(--surface);padding:1rem;overflow-x:auto}\
.tone-ok{--tone:var(--ok);--tone-bg:var(--ok-bg)}.tone-busy{--tone:var(--busy);--tone-bg:var(--busy-bg)}\
.tone-warn{--tone:var(--warn);--tone-bg:var(--warn-bg)}.tone-bad{--tone:var(--bad);--tone-bg:var(--bad-bg)}\
.hero{background:var(--tone-bg);padding:1.6rem 1.6rem 1.3rem;margin:0 0 1rem}\
.hero .state{color:var(--tone);font-size:2.4rem;font-weight:800;line-height:1.05;letter-spacing:-.02em;margin:0}\
.hero .sub{font-size:1.15rem;margin:.6rem 0 .2rem}.hero .sub:first-child{margin-top:0}.hero .meta{color:var(--muted);margin:.2rem 0 0}\
.callout{background:var(--tone-bg);padding:1.1rem 1.3rem;margin:0 0 1rem}\
.callout h2{color:var(--tone);margin:0 0 .4rem;font-size:1.2rem}\
.callout p:last-child,.callout form:last-child p{margin-bottom:0}\
.facts{display:grid;grid-template-columns:repeat(auto-fill,minmax(17rem,1fr));gap:.5rem;margin:1rem 0}\
.facts div{background:var(--surface);padding:.8rem 1rem}\
.facts dt{color:var(--muted);font-size:.875rem}.facts dd{margin:.15rem 0 0;font-weight:600;overflow-wrap:anywhere}\
.actions{display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin:1rem 0}\
.actions form,.actions p,form.inline{display:inline;margin:0}\
button,.button{display:inline-block;font:inherit;font-weight:600;line-height:1.3;padding:.6rem 1rem;border:0;border-radius:2px;\
background:var(--sunk);color:var(--ink);cursor:pointer;text-decoration:none;margin:.1rem 0}\
button:hover,.button:hover{background:var(--line)}\
button.primary,.button.primary{background:var(--btn);color:var(--btn-ink)}\
button.primary:hover,.button.primary:hover{opacity:.88}\
table{border-collapse:collapse;width:100%;background:var(--surface)}\
th,td{text-align:left;vertical-align:top;padding:.6rem .8rem;border-bottom:1px solid var(--line)}\
th{font-size:.875rem;font-weight:600;color:var(--muted)}\
td.num,th.num{text-align:right;font-variant-numeric:tabular-nums;white-space:nowrap}\
.scroll{overflow-x:auto;margin:.5rem 0}\
.kv td:first-child{color:var(--muted);width:40%}\
.pill{display:inline-block;padding:.1rem .55rem;border-radius:999px;font-size:.875rem;font-weight:650;\
background:var(--tone-bg);color:var(--tone);white-space:nowrap}\
fieldset{border:0;margin:0 0 1rem;padding:1.1rem 1.3rem;background:var(--surface)}\
legend{float:left;width:100%;padding:0;margin:0 0 .2rem;font-weight:700;font-size:1.1rem}\
legend+*{clear:both}\
.field{margin:1rem 0}.field:last-child{margin-bottom:.2rem}\
.field.locked{padding-left:.9rem;border-left:4px solid var(--warn)}\
.field label{display:block;font-weight:600;margin:0 0 .3rem}\
.help{color:var(--muted);font-size:.875rem;margin:.3rem 0 0}\
.tag{display:inline-block;margin-left:.5rem;padding:0 .45rem;font-size:.8rem;font-weight:650;color:var(--warn);background:var(--warn-bg)}\
input[type=text],input[type=number],input[type=password],input[type=file],textarea,select{font:inherit;width:100%;padding:.55rem .65rem;\
border:1px solid var(--line);border-radius:2px;background:var(--bg);color:var(--ink)}\
label{display:block;margin:.8rem 0 .3rem}\
label.check{display:flex;gap:.6rem;align-items:flex-start;font-weight:400}\
label.check input{margin-top:.3rem;width:1.1rem;height:1.1rem;flex:none}\
details{background:var(--surface);padding:.8rem 1rem;margin:1rem 0}summary{cursor:pointer;font-weight:600}\
.note{margin-top:2.5rem;color:var(--muted);font-size:.875rem}\
@media (max-width:40rem){main{padding:1.1rem 1rem 2.5rem}.hero{padding:1.2rem 1rem}.hero .state{font-size:1.85rem}\
h1{font-size:1.6rem}.kv td{display:block;width:auto;border:0;padding:.05rem .9rem}\
.kv td:first-child{width:auto;padding-top:.65rem;font-size:.875rem}.kv tr{display:block;border-bottom:1px solid var(--line);padding-bottom:.6rem}\
.jobs tr:first-child{display:none}.jobs tr{display:block;padding:.6rem .9rem;border-bottom:1px solid var(--line)}\
.jobs td{display:flex;gap:.75rem;border:0;padding:.15rem 0;text-align:left}\
.jobs td::before{content:attr(data-label);color:var(--muted);font-size:.875rem;min-width:5.5rem;padding-top:.1rem}\
fieldset{padding:1rem}}";

/// Turns each `<time datetime>` into the browser's local date and time.
/// Without it the page still reads: the text is UTC.
pub(super) const LOCAL_TIME_JS: &str = "(function(){var l=document.documentElement.lang;\
document.querySelectorAll('time[datetime]').forEach(function(t){var d=new Date(t.getAttribute('datetime'));\
if(!isNaN(d))t.textContent=d.toLocaleString(l,{dateStyle:'short',timeStyle:'short'})})})();";

/// A moment as `<time>`: on the PC's clock in the markup (the Windows zone
/// the supervisor sends), so a reader without JavaScript sees the same hour
/// as the taskbar; the browser's own local time once the page loads.
pub(super) fn when(unix: i64) -> String {
    let offset = crate::lending::offset_secs(crate::host::current(), unix);
    when_at(unix, offset)
}

pub(super) fn when_at(unix: i64, offset: i64) -> String {
    let iso = unix_to_iso(unix);
    let local = unix_to_iso(unix + offset);
    let text = local
        .replacen('T', " ", 1)
        .trim_end_matches('Z')
        .to_string();
    let zone = if offset == 0 {
        "UTC".to_string()
    } else {
        crate::lending::zone(offset)
    };
    format!(
        "<time datetime=\"{iso}\">{} {zone}</time>",
        &text[..text.len().min(16)]
    )
}

/// The colour of a job's status, and the word for it.
pub(super) fn job_status(job: &JobRecord, lang: Lang) -> String {
    let status = crate::jobs::status_of(job);
    let (tone, word) = match status {
        "ok" => ("ok", "ok"),
        "running" => ("busy", lang.t("running", "rodando")),
        "interrupted" => ("warn", lang.t("interrupted", "interrompida")),
        "timeout" => ("bad", lang.t("timeout", "tempo esgotado")),
        "killed" if job.oom_killed => ("bad", lang.t("out of memory", "sem memória")),
        "killed" => ("bad", lang.t("killed", "encerrada")),
        _ => ("bad", lang.t("failed", "falhou")),
    };
    format!("<span class=\"pill tone-{tone}\">{word}</span>")
}

/// A log's size in the unit that keeps it readable: 812 B, 14 KiB, 2.1 MiB.
pub(super) fn log_size(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{} KiB", b.div_ceil(1024)),
        b => format!("{:.1} MiB", b as f64 / 1048576.0),
    }
}

/// `registry.example/team/worker:tag` as `worker:tag`; the whole name is
/// in the title.
pub(super) fn short_image(image: &str) -> String {
    let short = image.rsplit('/').next().unwrap_or(image);
    format!("<span title=\"{}\">{}</span>", escape(image), escape(short))
}

/// A table of jobs, newest first, with the links to each one's log.
/// One row of [`jobs_table`]: the job, when the history still has it, and
/// its log, when there is one.
pub(crate) struct JobRow<'a> {
    pub id: String,
    pub job: Option<&'a JobRecord>,
    pub log_bytes: Option<u64>,
    pub log_written_at: Option<i64>,
    /// Its container shows a screen the page can open.
    pub screen: bool,
}

pub(super) fn jobs_table(rows: &[JobRow], lang: Lang) -> String {
    let (l_status, l_image, l_started, l_duration, l_exit, l_log) = (
        lang.t("Status", "Status"),
        lang.t("Image", "Imagem"),
        lang.t("Started", "Início"),
        lang.t("Duration", "Duração"),
        lang.t("Exit", "Saída"),
        lang.t("Log", "Log"),
    );
    let l_used = lang.t(
        "CPU / memory / network / disk",
        "CPU / memória / rede / disco",
    );
    let body: String = rows
        .iter()
        .map(|row| {
            let (job, id) = (row.job, &row.id);
            let links = match row.log_bytes {
                Some(bytes) => format!(
                    "<a href=\"/local/logs/{id}\">{open}</a> &middot; \
                     <a href=\"/local/logs/{id}?download=1\" download>{save}</a> <small>{size}</small>",
                    id = escape(id),
                    open = lang.t("open", "abrir"),
                    save = lang.t("download", "baixar"),
                    size = log_size(bytes),
                ),
                // Running: what it printed so far, read when opened.
                None if job.is_some_and(|j| !j.is_finished()) => format!(
                    "<a href=\"/local/logs/{id}\">{open}</a>",
                    id = escape(id),
                    open = lang.t("so far", "até agora"),
                ),
                None => "<span class=\"muted\">&ndash;</span>".to_string(),
            };
            let links = match row.screen.then(|| screen_links(id, lang)).flatten() {
                Some(screen) => format!("{screen} &middot; {links}"),
                None => links,
            };
            match job {
                Some(job) => format!(
                    "<tr><td data-label=\"{l_status}\">{status}</td><td data-label=\"{l_image}\"><span>{image}<br><small><code>{short}</code></small></span></td>\
                     <td data-label=\"{l_started}\">{started}</td><td class=\"num\" data-label=\"{l_duration}\">{duration}</td>\
                     <td class=\"num\" data-label=\"{l_used}\">{used}</td>\
                     <td class=\"num\" data-label=\"{l_exit}\">{exit}</td><td data-label=\"{l_log}\"><span>{links}</span></td></tr>",
                    status = job_status(job, lang),
                    used = used_cell(job, lang),
                    image = short_image(&job.image),
                    short = escape(&id[..id.len().min(12)]),
                    started = when(job.started_at),
                    duration = job
                        .duration_secs()
                        .map(ago)
                        .unwrap_or_else(|| "&ndash;".to_string()),
                    exit = job
                        .exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "&ndash;".to_string()),
                ),
                None => format!(
                    "<tr><td data-label=\"{l_status}\"><span class=\"pill tone-warn\">?</span></td>\
                     <td data-label=\"{l_image}\"><small><code>{short}</code></small></td>\
                     <td data-label=\"{l_started}\">{written}</td><td class=\"num\" data-label=\"{l_duration}\">&ndash;</td>\
                     <td class=\"num\" data-label=\"{l_used}\">&ndash;</td>\
                     <td class=\"num\" data-label=\"{l_exit}\">&ndash;</td><td data-label=\"{l_log}\"><span>{links}</span></td></tr>",
                    short = escape(&id[..id.len().min(12)]),
                    written = row.log_written_at.map(when).unwrap_or_default(),
                ),
            }
        })
        .collect();
    format!(
        "<div class=\"scroll\"><table class=\"jobs\"><tr><th>{l_status}</th><th>{l_image}</th><th>{l_started}</th>\
         <th class=\"num\">{l_duration}</th><th class=\"num\">{l_used}</th><th class=\"num\">{l_exit}</th><th>{l_log}</th></tr>{body}</table></div>"
    )
}

/// `5.5 s / 300 MiB / 12 MiB / 700 MiB`: the CPU time a job used, the most
/// memory it held and what it moved on the network, from readings every 30
/// seconds, and what it wrote to its disk, read at its end. A dash for what
/// was not read.
pub(super) fn used_cell(job: &JobRecord, lang: Lang) -> String {
    if let Some(text) = crate::jobs::pull_text(job, lang == Lang::Pt) {
        return escape(&text);
    }
    let parts = [
        job.cpu_ms.map(|ms| format!("{:.1} s", ms as f64 / 1000.0)),
        job.memory_peak.map(crate::jobs::memory_text),
        job.network_bytes.map(crate::jobs::memory_text),
        job.disk_bytes.map(crate::jobs::memory_text),
    ];
    if parts.iter().all(Option::is_none) {
        return "&ndash;".to_string();
    }
    parts
        .iter()
        .map(|part| part.as_deref().map_or_else(|| "&ndash;".into(), escape))
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Everything around a page's body: one language, and a link to the other.
pub(super) fn shell(lang: Lang, here: &str, refresh: Option<(u32, &str)>, body: &str) -> String {
    let refresh = refresh
        .map(|(secs, url)| format!("<meta http-equiv=\"refresh\" content=\"{secs};url={url}\">"))
        .unwrap_or_default();
    let (other, other_name) = match lang {
        Lang::En => ("pt", "Português"),
        Lang::Pt => ("en", "English"),
    };
    let nav: String = [
        ("/", lang.t("Status", "Status")),
        ("/local/logs", lang.t("Jobs and logs", "Tarefas e logs")),
        ("/local/safety", lang.t("Safety", "Segurança")),
        ("/local/managed", lang.t("Managed", "Gerenciados")),
        // What to expect, in short answers. The one page that is not here.
        (
            lang.t(
                "https://github.com/nailtongomes/shutup-and-run/blob/main/docs/FAQ.md",
                "https://github.com/nailtongomes/shutup-and-run/blob/main/docs/FAQ.pt-BR.md",
            ),
            lang.t("Questions", "Dúvidas"),
        ),
    ]
    .iter()
    .map(|(path, name)| {
        let current = if *path == here || (here.starts_with(path) && *path != "/") {
            " aria-current=\"page\""
        } else {
            ""
        };
        format!("<a{current} href=\"{path}\">{name}</a>")
    })
    .collect();
    format!(
        "<!doctype html><html lang=\"{code}\"><head><meta charset=\"utf-8\">{refresh}\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>shutup-and-run</title><style>{css}</style></head><body>\
         <header class=\"bar\"><a class=\"brand\" href=\"/\">shutup-and-run<span>{version}</span></a>\
         <nav aria-label=\"{t_nav}\">{nav}</nav>\
         <a lang=\"{other_code}\" href=\"/local/lang?set={other}&amp;to={here}\">{other_name}</a></header>\
         <main>{body}</main><script>{js}</script></body></html>",
        code = lang.t("en", "pt-BR"),
        other_code = lang.t("pt-BR", "en"),
        version = env!("CARGO_PKG_VERSION"),
        css = PAGE_CSS,
        js = LOCAL_TIME_JS,
        t_nav = lang.t("Pages", "Páginas"),
    )
}

pub(crate) fn render(view: &View) -> String {
    use crate::safety::Admission;
    let lang = view.lang;
    let (used, total) = match view.slots {
        Some((used, total)) => (used, total),
        None => (0, 0),
    };
    let admission = view.safety.filter(|s| s.applies).map(|s| s.admission);
    let paused_until = view
        .paused_until
        .map(|until| crate::lending::hour_at(view.computer.and_then(|c| c.host), until));
    // One word for the whole state, its colour, and one sentence under it.
    let (state, tone, sub) = match worker_state(view.slots.is_none(), view.draining, used, false) {
        "failed" => (
            lang.t("DOCKER IS DOWN", "DOCKER PAROU"),
            "bad",
            lang.t(
                "Docker is not answering, so no job can start.",
                "O Docker não está respondendo, então nenhuma tarefa pode começar.",
            )
            .to_string(),
        ),
        "draining" => (
            lang.t("PAUSED", "PAUSADO"),
            "warn",
            match &paused_until {
                Some(at) => format!(
                    "{} {at}. {}",
                    lang.t("No new job starts until", "Nenhuma tarefa nova começa até"),
                    lang.t(
                        "Then it takes jobs again by itself. A job already running finishes.",
                        "Depois ele volta a aceitar sozinho. Uma tarefa que já roda termina.",
                    )
                ),
                None => lang
                    .t(
                        "No new job starts until you resume. A job already running finishes.",
                        "Nenhuma tarefa nova começa até você retomar. Uma tarefa que já roda termina.",
                    )
                    .to_string(),
            },
        ),
        _ => match admission {
            Some(Admission::AuthorizationRequired) => (
                lang.t(
                    "WAITING FOR YOUR AUTHORIZATION",
                    "ESPERANDO A SUA AUTORIZAÇÃO",
                ),
                "warn",
                lang.t(
                    "No job starts until the owner of this computer decides.",
                    "Nenhuma tarefa começa até o dono deste computador decidir.",
                )
                .to_string(),
            ),
            Some(Admission::Blocked) => (
                lang.t(
                    "NEW JOBS BLOCKED FOR SAFETY",
                    "TAREFAS NOVAS BLOQUEADAS POR SEGURANÇA",
                ),
                "bad",
                lang.t(
                    "To protect this computer. It clears by itself.",
                    "Para proteger este computador. Passa sozinho.",
                )
                .to_string(),
            ),
            _ if used > 0 => (
                lang.t("RUNNING", "RODANDO"),
                "busy",
                format!(
                    "{} {used} / {total}",
                    lang.t("Working now: jobs", "Trabalhando agora: tarefas")
                ),
            ),
            _ => match view.computer.and_then(|c| c.hold.as_ref()) {
                // Outside lend_hours, a low battery, a presentation: it
                // clears by itself and nobody has to do anything.
                Some(hold) => (
                    lang.t("WAITING", "ESPERANDO"),
                    "warn",
                    format!(
                        "{}. {}",
                        crate::lending::label(&hold.code, lang == Lang::Pt),
                        match hold.resumes_at {
                            Some(at) => format!(
                                "{} {}.",
                                lang.t(
                                    "New jobs start again by themselves at",
                                    "As tarefas novas voltam sozinhas"
                                ),
                                crate::lending::day_hour(
                                    view.computer.and_then(|c| c.host),
                                    at,
                                    lang == Lang::Pt
                                )
                            ),
                            None => lang
                                .t(
                                    "New jobs start again by themselves.",
                                    "As tarefas novas voltam sozinhas."
                                )
                                .to_string(),
                        }
                    ),
                ),
                None => (
                    lang.t("RUNNING", "RODANDO"),
                    "ok",
                    lang.t(
                        "Idle and ready: no job is running.",
                        "Livre e pronto: nenhuma tarefa rodando.",
                    )
                    .to_string(),
                ),
            },
        },
    };
    let managed_on = view.managed.is_some_and(|(on, _, _)| on);
    let poll_line = match (view.polls, view.last_poll) {
        _ if managed_on => String::new(),
        (false, _) => lang.t("no poll URL", "sem URL de poll").to_string(),
        (true, None) => lang
            .t("not asked for work yet", "ainda não pediu trabalho")
            .to_string(),
        (true, Some((at, how))) => format!(
            "{} {} &middot; {}",
            lang.t("last poll", "último poll"),
            when(at),
            match how {
                "task" => lang.t("got a job", "recebeu tarefa"),
                "nothing" => lang.t("no job waiting", "nenhuma tarefa esperando"),
                "task_rejected" => lang.t("refused a task", "recusou uma tarefa"),
                "not_approved" => lang.t("machine not approved yet", "máquina ainda não aprovada"),
                _ => lang.t("error", "erro"),
            }
        ),
    };
    let meta = [
        format!("{} ({})", escape(view.worker), escape(view.os)),
        poll_line,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" &middot; ");
    let hero = format!(
        "<section class=\"hero tone-{tone}\"><h1 class=\"state\">{state}</h1>\
         <p class=\"sub\">{sub}</p><p class=\"meta\">{meta}</p></section>"
    );

    // What needs a person, first, each with its one next step.
    let mut todo: Vec<String> = Vec::new();
    let callout = |tone: &str, title: &str, body: String| {
        format!("<section class=\"callout tone-{tone}\"><h2>{title}</h2>{body}</section>")
    };
    if view.slots.is_none() {
        todo.push(callout(
            "bad",
            lang.t("Docker is not answering", "O Docker não está respondendo"),
            format!(
                "<p>{} <code>shutup-and-run doctor</code></p>",
                lang.t(
                    "In a terminal on this computer, run this; each line that failed says what to do:",
                    "Num terminal deste computador, rode isto; cada linha que falhou diz o que fazer:",
                )
            ),
        ));
    }
    if let Some(report) = view.safety.filter(|s| s.applies) {
        match report.admission {
            Admission::AuthorizationRequired => todo.push(callout(
                "warn",
                lang.t("Your authorization is needed", "A sua autorização é necessária"),
                format!(
                    "<p>{}</p><ul>{}</ul><p><a class=\"button primary\" href=\"/local/safety\">{}</a></p>",
                    lang.t(
                        "No job starts until you decide. Running jobs on this computer now has a risk:",
                        "Nenhuma tarefa começa até você decidir. Rodar tarefas neste computador agora tem um risco:",
                    ),
                    findings_list(&report.unauthorized(), lang),
                    lang.t("Read the risks and decide", "Ler os riscos e decidir"),
                ),
            )),
            Admission::Blocked => todo.push(callout(
                "bad",
                lang.t("New jobs are blocked", "Tarefas novas estão bloqueadas"),
                format!(
                    "<p>{}</p><ul>{}</ul><p><a href=\"/local/safety\">{}</a></p>",
                    lang.t(
                        "No new job starts now, to protect this computer. It clears by itself:",
                        "Nenhuma tarefa nova começa agora, para proteger este computador. Passa sozinho:",
                    ),
                    findings_list(&report.blocked(), lang),
                    lang.t("Safety of this computer", "Segurança deste computador"),
                ),
            )),
            Admission::Open => {}
        }
    }
    if let Some(percent) = crate::lending::on_battery(view.computer.and_then(|c| c.host)) {
        todo.push(callout(
            "warn",
            lang.t("This PC is on its battery", "Este PC está na bateria"),
            format!(
                "<p>{percent}%. {}</p>",
                lang.t(
                    "Jobs still start, and use the battery. Below 60% no new job starts until the PC is plugged in.",
                    "As tarefas ainda começam, e gastam a bateria. Abaixo de 60% nenhuma tarefa nova começa até o PC ir para a tomada.",
                )
            ),
        ));
    }
    if let Some(need) = view.memory.and_then(|m| m.need) {
        let amount = crate::resources::human(need.to_free_bytes);
        let body = match need.place {
            "wsl2" => format!(
                "<p>{} {amount}. {}</p>",
                lang.t(
                    "WSL2, where the jobs run, needs about",
                    "O WSL2, onde as tarefas rodam, precisa de mais",
                ),
                lang.t(
                    "What a running job holds is freed when it ends; closing programs on Windows does not help here.",
                    "O que uma tarefa em execução ocupa é liberado quando ela termina; fechar programas no Windows não ajuda aqui.",
                )
            ),
            _ => format!(
                "<p>{} {amount} {}</p>{}",
                lang.t(
                    "For the next job to start, free about",
                    "Para a próxima tarefa começar, libere cerca de",
                ),
                lang.t(
                    "of memory: close a program you do not need now. Or just wait: jobs start again by themselves.",
                    "de memória: feche um programa que não precisa agora. Ou só espere: as tarefas voltam sozinhas.",
                ),
                if view.programs.is_empty() {
                    String::new()
                } else {
                    format!(
                        "<p>{} {}</p>",
                        lang.t("Using the most memory:", "Usando mais memória:"),
                        escape(&crate::memory::programs_in(
                view.programs,
                lang.t("processes", "processos"),
            ))
                    )
                }
            ),
        };
        todo.push(callout(
            "warn",
            lang.t("Memory is short", "Falta memória"),
            body,
        ));
    }
    if view.draining {
        todo.push(callout(
            "warn",
            lang.t("The worker is paused", "O worker está pausado"),
            format!(
                "<p>{}</p><form method=\"post\" action=\"/local/resume\"><p>\
                 <button class=\"primary\">{}</button></p></form>",
                match &paused_until {
                    Some(at) => format!(
                        "{} {at}.",
                        lang.t(
                            "It takes no new job, and takes them again by itself at",
                            "Ele não pega tarefa nova, e volta a aceitar sozinho às",
                        )
                    ),
                    None => lang
                        .t(
                            "It takes no new job. A pause ends when the PC restarts.",
                            "Ele não pega tarefa nova. A pausa termina quando o PC reinicia.",
                        )
                        .to_string(),
                },
                lang.t("Resume taking jobs", "Voltar a aceitar tarefas"),
            ),
        ));
    }
    for (name, missing) in &view.needs_secret {
        todo.push(callout(
            "warn",
            lang.t("A managed container needs a secret", "Um container gerenciado precisa de um segredo"),
            format!(
                "<p><b>{name}</b>: {} <code>{missing}</code></p><p>{}</p>\
                 <p><a class=\"button primary\" href=\"/local/managed/edit?name={name}\">{}</a></p>",
                lang.t("no value for", "sem valor para"),
                lang.t(
                    "It does not start until each secret has a value. The value is typed once and never shown again.",
                    "Ele não começa até cada segredo ter um valor. O valor é digitado uma vez e nunca mais aparece.",
                ),
                lang.t("Give it the value", "Informar o valor"),
                name = escape(name),
                missing = escape(missing),
            ),
        ));
    }
    if let Some(warning) = view.warning {
        todo.push(callout(
            "bad",
            lang.t(
                "The config file has a problem",
                "O arquivo de configuração tem um problema",
            ),
            format!("<p>{}</p>", escape(warning)),
        ));
    }
    if let (true, false, Some(error)) = (view.polls, managed_on, view.poll_error) {
        todo.push(callout(
            "warn",
            lang.t("The poll URL did not answer well", "A URL de poll não respondeu bem"),
            format!(
                "<p><span class=\"bad\">{}</span></p><p>{}</p>",
                escape(error),
                lang.t(
                    "The worker keeps trying by itself. If this stays, check the poll URL in the settings or with whoever runs it.",
                    "O worker continua tentando sozinho. Se isso continuar, confira a URL de poll na configuração ou com quem a mantém.",
                ),
            ),
        ));
    }

    let off = match view.slots {
        Some((0, _)) => lang.t("YES, the PC can be turned off.", "SIM, pode desligar o PC."),
        Some(_) => lang.t(
            "NOT now: a job is running.",
            "NÃO agora: há tarefa rodando.",
        ),
        None => "?",
    };
    let slots = match view.slots {
        Some((used, total)) => format!("{used} / {total}"),
        None => "?".to_string(),
    };
    let last = match view.last {
        Some(job) => format!(
            "{} {} <small>{} {}</small>",
            job_status(job, lang),
            short_image(&job.image),
            lang.t("started", "início"),
            when(job.started_at),
        ),
        None => lang.t("none yet", "nenhuma ainda").to_string(),
    };
    let queue = match (view.polls, view.poll_error) {
        _ if managed_on => lang
            .t(
                "off: managed mode takes no job from outside",
                "desligada: o modo gerenciado não pega tarefa de fora",
            )
            .to_string(),
        (false, _) => lang
            .t(
                "no poll URL: nothing to do",
                "sem URL de poll: nada a fazer",
            )
            .to_string(),
        (true, None) => lang.t("answering", "respondendo").to_string(),
        (true, Some(_)) => format!(
            "<span class=\"bad\">{}</span>",
            lang.t("not answering well", "não está respondendo bem")
        ),
    };
    let managed = match view.managed {
        None => String::new(),
        Some((on, running, total)) => format!(
            "<div><dt><a href=\"/local/managed\">{}</a></dt><dd>{}</dd></div>",
            lang.t("Managed containers", "Containers gerenciados"),
            if on {
                format!(
                    "{} &middot; {running} / {total} {}",
                    lang.t("on", "ligado"),
                    lang.t("running", "rodando"),
                )
            } else {
                format!("{} &middot; {total}", lang.t("off", "desligado"))
            },
        ),
    };
    let fact = |name: &str, value: &str| format!("<div><dt>{name}</dt><dd>{value}</dd></div>");
    let facts = format!(
        "<dl class=\"facts\">{}{}{}{}{managed}{}</dl>",
        fact(lang.t("Turn off?", "Pode desligar?"), off),
        fact(lang.t("Jobs now", "Tarefas agora"), &slots),
        fact(lang.t("Last job", "Última tarefa"), &last),
        fact(lang.t("Job queue", "Fila de tarefas"), &queue),
        fact(
            lang.t("Machine", "Máquina"),
            &format!("{} ({})", escape(view.worker), escape(view.os))
        ),
    );
    let pause = if view.draining {
        String::new()
    } else {
        let mut forms = format!(
            "<form method=\"post\" action=\"/local/pause\"><button>{}</button></form>",
            lang.t("Pause: take no new jobs", "Pausar: não pegar novas tarefas")
        );
        for (span, en, pt) in [
            ("1h", "for 1 hour", "por 1 hora"),
            ("3h", "for 3 hours", "por 3 horas"),
            ("day", "for the rest of the day", "pelo resto do dia"),
        ] {
            forms.push_str(&format!(
                "<form method=\"post\" action=\"/local/pause?for={span}\"><button>{}</button></form>",
                lang.t(en, pt)
            ));
        }
        forms
    };
    let settings = if view.editable {
        format!(
            "<a class=\"button\" href=\"/local/config\">{}</a>",
            lang.t("Settings", "Configuração")
        )
    } else {
        String::new()
    };
    let recent = if view.recent.is_empty() {
        String::new()
    } else {
        let rows: Vec<JobRow> = view
            .recent
            .iter()
            .map(|(job, log_bytes)| JobRow {
                id: job.id.clone(),
                job: Some(job),
                log_bytes: *log_bytes,
                log_written_at: None,
                screen: view.screens.contains(&job.id),
            })
            .collect();
        format!(
            "<h2>{}</h2>{}<p><a href=\"/local/logs\">{}</a></p>",
            lang.t("Last jobs", "Últimas tarefas"),
            jobs_table(&rows, lang),
            lang.t("All jobs and their logs", "Todas as tarefas e os logs"),
        )
    };
    let body = format!(
        "{hero}{todo}{facts}<div class=\"actions\">{pause}{settings}</div>{recent}{computer}<p class=\"note\">{note}</p>",
        todo = todo.concat(),
        computer = computer_section(view),
        note = lang.t(
            "This page opens only on this computer and reloads every 10 s. A pause with no end ends when the PC restarts. Times are in this computer's time zone.",
            "Esta página só abre neste computador e se atualiza a cada 10 s. Uma pausa sem prazo termina quando o PC reinicia. Os horários estão no fuso deste computador.",
        ),
    );
    shell(lang, "/", Some((10, "/")), &body)
}

/// "Computer resources": what the machine has, what a job may take, and
/// whether a new job could start. Readings only: a figure that was not read
/// is left out or shown as not reported, never guessed.
pub(super) fn computer_section(view: &View) -> String {
    use crate::resources::human;
    let (Some(computer), Some(limits)) = (view.computer, view.limits) else {
        return String::new();
    };
    let lang = view.lang;
    let windows = view.os == "windows";
    let mut rows: Vec<(&str, String)> = Vec::new();
    rows.push((
        lang.t("Operating system", "Sistema operacional"),
        if windows {
            lang.t(
                "Windows (jobs run inside WSL2)",
                "Windows (as tarefas rodam dentro do WSL2)",
            )
            .to_string()
        } else {
            escape(view.os)
        },
    ));
    let machine = |cpus: Option<u64>, total: Option<u64>, available: Option<u64>| {
        let mut parts = Vec::new();
        if let Some(cpus) = cpus {
            parts.push(format!("{cpus} {}", lang.t("processors", "processadores")));
        }
        if let Some(total) = total {
            parts.push(format!(
                "{} {}",
                human(total),
                lang.t("of memory", "de memória")
            ));
        }
        if let Some(available) = available {
            parts.push(format!(
                "{} {}",
                human(available),
                lang.t("available", "disponível")
            ));
        }
        if parts.is_empty() {
            lang.t("not reported", "não informado").to_string()
        } else {
            parts.join(", ")
        }
    };
    let inner = machine(
        computer.cpus,
        computer.memory_total,
        computer.memory_available,
    );
    if windows {
        let host = computer.host.unwrap_or_default();
        rows.push((
            lang.t("This PC (Windows)", "Este PC (Windows)"),
            machine(host.cpus, host.memory_total, host.memory_available),
        ));
        rows.push((
            lang.t(
                "WSL2 (its limit, and what is free)",
                "WSL2 (o limite dele, e o que está livre)",
            ),
            inner,
        ));
    } else {
        rows.push((lang.t("This machine", "Esta máquina"), inner));
    }
    let no_limit = lang.t("no limit", "sem limite");
    rows.push((
        lang.t("Limit of each job", "Limite de cada tarefa"),
        format!(
            "CPU: {}, {}: {}{}",
            limits
                .max_job_cpus
                .map(|c| c.to_string())
                .unwrap_or_else(|| no_limit.to_string()),
            lang.t("memory", "memória"),
            limits
                .max_job_memory_bytes
                .map(human)
                .unwrap_or_else(|| no_limit.to_string()),
            limits.memory_note(limits.max_job_memory_default, lang),
        ),
    ));
    let not_checked = lang.t("not checked", "não verificado");
    let at_least = |bytes: u64| match bytes {
        0 => not_checked.to_string(),
        bytes => human(bytes),
    };
    rows.push((
        lang.t("A new job needs free", "Uma tarefa nova precisa de livre"),
        format!(
            "{}: {}{}, {}: {}",
            lang.t("memory", "memória"),
            at_least(limits.min_free_memory_bytes),
            limits.memory_note(limits.min_free_memory_default, lang),
            lang.t("disk", "disco"),
            at_least(limits.min_free_disk_bytes),
        ),
    ));
    rows.push((
        lang.t("Jobs running / at most", "Tarefas rodando / máximo"),
        match view.slots {
            Some((used, total)) => format!("{used} / {total}"),
            None => "?".to_string(),
        },
    ));
    if windows {
        let idle = match computer.host.and_then(|host| host.idle_secs) {
            Some(secs) => ago(secs as i64),
            None => lang.t("not reported", "não informado").to_string(),
        };
        let rule = match computer.min_idle_secs {
            0 => lang
                .t("jobs start at any time", "tarefas começam a qualquer hora")
                .to_string(),
            secs => format!(
                "{} {}",
                lang.t("a job starts after", "uma tarefa começa depois de"),
                ago(secs as i64)
            ),
        };
        rows.push((
            lang.t("PC without use for", "PC sem uso há"),
            format!("{idle} ({rule})"),
        ));
        let host = computer.host.unwrap_or_default();
        rows.push((
            lang.t("Power", "Energia"),
            match (host.on_battery, host.battery_percent) {
                (Some(true), Some(percent)) => format!(
                    "{} {percent}% ({})",
                    lang.t("on the battery,", "na bateria,"),
                    lang.t(
                        "below 60% no new job starts",
                        "abaixo de 60% nenhuma tarefa nova começa"
                    )
                ),
                (Some(true), None) => lang.t("on the battery", "na bateria").to_string(),
                (Some(false), _) => lang.t("plugged in", "na tomada").to_string(),
                (None, _) => lang.t("not reported", "não informado").to_string(),
            },
        ));
    }
    rows.push((
        lang.t("Lends itself", "Empresta"),
        match &computer.lend_hours {
            None => lang.t("at any time", "a qualquer hora").to_string(),
            Some(hours) => format!(
                "<code>{}</code> &middot; {} {}",
                escape(hours),
                lang.t("now", "agora"),
                escape(&computer.clock)
            ),
        },
    ));
    rows.push((
        lang.t("Cleanup", "Limpeza"),
        format!(
            "{} &middot; {}",
            lang.t(
                "every day, the images no job used for 30 days",
                "todo dia, as imagens que nenhuma tarefa usou em 30 dias",
            ),
            match computer.cleanup {
                None => lang.t("not run yet", "ainda não rodou").to_string(),
                Some(c) => format!(
                    "{} {}: {} {}, {} {}",
                    lang.t("last", "última"),
                    when(c.at),
                    c.images,
                    lang.t("removed", "removidas"),
                    crate::resources::human(c.freed_bytes),
                    lang.t("freed", "liberados"),
                ),
            }
        ),
    ));
    if !view.programs.is_empty() {
        // The list comes while the PC's memory is tight (under 20%), which may
        // not stop a job: then there is no "Memory is short" box to explain it.
        let short = view.memory.is_some_and(|m| m.need.is_some());
        rows.push((
            if short {
                lang.t("Using the most memory", "Usando mais memória")
            } else {
                lang.t(
                    "Memory is tight, jobs still start; using the most",
                    "Memória apertada, as tarefas ainda começam; usando mais",
                )
            },
            escape(&crate::memory::programs_in(
                view.programs,
                lang.t("processes", "processos"),
            )),
        ));
    }
    if let Some(memory) = view.memory.filter(|m| m.waited_week_secs > 0) {
        rows.push((
            lang.t("Waited for memory", "Esperou por memória"),
            format!(
                "{} {} &middot; {} {}",
                lang.t("today", "hoje"),
                crate::memory::duration_text(memory.waited_today_secs),
                lang.t("7 days", "7 dias"),
                crate::memory::duration_text(memory.waited_week_secs)
            ),
        ));
    }
    if let Some(hours) = view.memory.and_then(|m| m.short_hours.as_ref()) {
        rows.push((
            lang.t("Memory short, 7 days", "Memória curta, 7 dias"),
            format!("<code>{}</code>", escape(&hours.when)),
        ));
    }
    let admission = match (view.slots, view.draining, view.waiting_for) {
        (None, _, _) => lang
            .t("no: Docker is down", "não: o Docker parou")
            .to_string(),
        (_, true, _) => lang.t("no: paused", "não: pausado").to_string(),
        (Some((used, total)), _, _) if used >= total => lang
            .t(
                "no: busy, every slot is taken",
                "não: ocupado, todas as vagas em uso",
            )
            .to_string(),
        _ if view
            .safety
            .is_some_and(|s| s.admission == crate::safety::Admission::Blocked) =>
        {
            lang.t(
                "no: blocked to protect this computer",
                "não: bloqueado para proteger este computador",
            )
            .to_string()
        }
        _ if view
            .safety
            .is_some_and(|s| s.admission == crate::safety::Admission::AuthorizationRequired) =>
        {
            lang.t(
                "no: waiting for your authorization",
                "não: esperando a sua autorização",
            )
            .to_string()
        }
        (_, _, Some(_)) if computer.user_active => lang
            .t("waiting: the PC is in use", "esperando: o PC está em uso")
            .to_string(),
        (_, _, Some(_)) if computer.hold.is_some() => format!(
            "{}: {}",
            lang.t("waiting", "esperando"),
            computer
                .hold
                .as_ref()
                .map(|h| crate::lending::label(&h.code, lang == Lang::Pt))
                .unwrap_or_default()
        ),
        (_, _, Some(why)) => format!(
            "{}: {}",
            lang.t(
                "waiting, not enough resources",
                "esperando, recursos insuficientes"
            ),
            escape(why)
        ),
        _ => lang.t("yes", "sim").to_string(),
    };
    rows.push((
        lang.t("Can a new job start?", "Pode começar tarefa nova?"),
        admission,
    ));
    let delivery = computer.delivery;
    rows.push((
        lang.t("Interrupted jobs", "Tarefas interrompidas"),
        format!(
            "{} ({} {})",
            delivery.interrupted,
            delivery.interrupted_unnotified,
            lang.t("not notified", "sem aviso entregue")
        ),
    ));
    rows.push((
        lang.t("Callback delivery", "Entrega de callbacks"),
        format!(
            "{} {}, {} {}",
            delivery.pending,
            lang.t("waiting for a new try", "aguardando nova tentativa"),
            delivery.failed,
            lang.t("given up", "desistidos")
        ),
    ));
    let rows: String = rows
        .iter()
        .map(|(name, value)| format!("<tr><td>{name}</td><td>{value}</td></tr>"))
        .collect();
    format!(
        "<h2>{}</h2><table class=\"kv\">{rows}</table>",
        lang.t("Computer resources", "Recursos do computador")
    )
}
