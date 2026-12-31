// Micro apps (1.5.0): what runs in a slot of a Linux server all the time,
// each under a path of one address of the owner's, open or behind a user and
// a password. The page asks the panel, and the panel its servers
// (`src/webpanel/apps.rs`); a value of an env is never read back.
import { $, ask, bytes, clock, esc, every, fill, fmt, notify, onUnauthorized, openDialog, request, texts, when } from "/ui/core.js";

const T = texts("apps");
fill(T);
onUnauthorized(() => location.assign("/login?to=/apps"));

let data = null;
/** By repository and version: the commit GitHub has there now. */
let commits = {};
const MB = 1024 * 1024;
const TONE = { ok: "ok", starting: "muted", changing: "muted", restarting: "bad", down: "bad", silent: "bad", full: "bad", off: "muted" };
const find = (server, name) => data?.apps.find((a) => a.server === server && a.name === name);

/** Where an app is seen: this page's own scheme, on the apps' name. */
const linkOf = (name) => data?.host ? `${location.protocol}//${data.host}/${name}/` : "";

function said(r) {
  const a = r.data || {};
  // Said in this page's language where it is known; else the server's words.
  if (T["e_" + a.own]) return T["e_" + a.own];
  if (a.hint) return a.answer?.error ? `${a.hint} (${a.answer.error})` : a.hint;
  return a.error || fmt(T.refused, r.status);
}

function progress(app) {
  const c = app.change;
  if (!c) return "";
  const now = T["w_" + c.what] || c.what;
  const down = c.download_bytes ? ` · ${fmt(T.downloading, bytes(c.downloaded_bytes), bytes(c.download_bytes))}` : "";
  return `<p class="small">${esc(now + down)}</p>`;
}

function noteOf(app) {
  const n = app.note;
  if (!n) return "";
  const what = n.kept ? T.kept_before : T["n_" + n.code] || T.n_failed;
  return `<div class="flash ${n.kept ? "warn" : "bad"} small"><strong>${esc(what)}</strong> ${esc(n.hint || "")}
    ${n.detail ? `<br><span class="mono">${esc(n.detail)}</span>` : ""}
    ${n.log ? `<details><summary>${esc(T.log_end)}</summary><pre class="mono small wrap">${esc(n.log)}</pre></details>` : ""}</div>`;
}

/** How long ago, in this page's words. */
function ago(at) {
  const secs = Math.max(0, Date.now() / 1000 - at);
  return secs < 3600 ? fmt(T.ago_min, Math.max(1, Math.floor(secs / 60))) : secs < 86400 ? fmt(T.ago_hours, Math.floor(secs / 3600)) : fmt(T.ago_days, Math.floor(secs / 86400));
}
/** The last who came in, or since when nobody did. */
const visited = (app) => app.visited_at ? fmt(T.visited, ago(app.visited_at)) : data.visits_since ? fmt(T.not_visited, when(data.visits_since)) : "";
/** There is another commit under the version it was made from. */
const newerOf = (app) => { const now = app.code?.commit && commits[app.code.from]; return now && now !== app.code.commit ? now : ""; };
/** One version in a few words: its code's commit, or its image. */
function versionOf(v) {
  if (v.code?.commit) return `${v.code.from} (${v.code.commit.slice(0, 7)})`;
  return v.image_exact ? `${v.image} (${v.image_exact.split("@sha256:")[1]?.slice(0, 7)})` : v.image;
}

/** What it may write outside /data; one made before 1.7.0 goes by the usual. */
const diskOf = (app) => app.disk_max_bytes ?? 2048 * MB;

function card(app) {
  const url = linkOf(app.name), busy = app.state === "changing";
  const id = `data-server="${esc(app.server)}" data-name="${esc(app.name)}"`;
  const act = (what, text, tone = "") => `<button type="button" class="small ${tone}" data-act="${what}" ${id}>${esc(text)}</button>`;
  const who = !app.published ? `<span class="warn">${esc(T.no_path)}</span>`
    : app.user ? esc(fmt(T.asks_login, app.user)) : `<span class="warn">${esc(T.is_open)}</span>`;
  const near = app.data_bytes != null && app.data_bytes >= app.data_max_bytes * .9;
  return `<section class="card app" ${id}>
    <div class="row"><h2>/${esc(app.name)}</h2> <span class="${TONE[app.state] || "muted"}">${esc(T["s_" + app.state] || app.state)}</span>
      ${app.since && app.state !== "ok" ? `<span class="small muted">${esc(fmt(T.since, new Date(app.since * 1000).toDateString() === new Date().toDateString() ? clock(app.since) : when(app.since)))}</span>` : ""}</div>
    ${url && app.published ? `<p><a class="mono" href="${esc(url)}" target="_blank" rel="noopener">${esc(url)}</a></p>` : ""}
    <p class="small"><span class="mono">${esc(app.code ? app.code.from : app.image)}</span>${app.code?.commit ? ` <span class="muted">${esc(fmt(T.commit, app.code.commit.slice(0, 7)))}</span>` : ""}${newerOf(app) ? ` <span class="warn">${esc(T.newer_code)}</span>` : ""}${app.by ? ` <span class="muted">· ${esc(fmt(T.by_agent, app.by))}</span>` : ""}<br>
      <span class="muted">${esc(app.server)} · ${who} · ${esc(fmt(T.memory_use, app.memory_used_bytes == null ? "–" : bytes(app.memory_used_bytes), bytes(app.memory_bytes)))}
      · <span class="${near ? "warn" : ""}">${esc(fmt(T.data_use, app.data_bytes == null ? "–" : bytes(app.data_bytes), bytes(app.data_max_bytes)))}</span>
      ${app.disk_bytes == null ? "" : ` · <span class="${app.disk_bytes >= diskOf(app) * .9 ? "warn" : ""}">${esc(fmt(T.disk_use, bytes(app.disk_bytes), bytes(diskOf(app))))}</span>`}
      ${app.port ? ` · ${esc(fmt(T.port, app.port))}` : ""}${app.published && visited(app) ? ` · ${esc(visited(app))}` : ""}</span>
      ${app.revived_at ? `<br><span class="warn">${esc(fmt(T.revived, ago(app.revived_at)))}</span>` : ""}</p>
    ${progress(app)}${noteOf(app)}
    <div class="row">
      ${busy ? (app.change?.what === "stopping" || app.change?.what === "copying" ? "" : act("stop", T.give_up)) : app.on
        ? act("change", T.change) + act("restart", T.restart) + act("stop", T.stop)
        : act("start", T.start, "primary") + act("change", T.change)}
      ${act("access", app.published ? T.access : T.publish, app.published ? "" : "primary")}
      ${act("log", T.log)}
      ${busy || !app.before ? "" : act("back", T.back_version)}
      ${busy ? "" : act("data", T.download) + act("remove", T.remove, "danger")}
    </div></section>`;
}

function paintRemoved() {
  const all = data.removed || [];
  $("removed").hidden = !all.length;
  $("removed-now").textContent = all.length || "";
  $("removed-list").innerHTML = all.map((app) => {
    const id = `data-server="${esc(app.server)}" data-name="${esc(app.name)}" data-id="${esc(app.id)}"`;
    return `<p class="row"><strong>/${esc(app.name)}</strong> <span class="small muted">${esc(app.server)} · ${esc(fmt(T.removed_at, when(app.removed_at)))} · ${esc(fmt(T.removed_until, when(app.until)))}${app.data_bytes ? ` · ${esc(bytes(app.data_bytes))}` : ""}</span>
      <button type="button" class="small" data-act="restore" ${id}>${esc(T.restore)}</button> <button type="button" class="small danger" data-act="end" ${id}>${esc(T.end)}</button></p>`;
  }).join("");
}

let painted = "";
function paint() {
  const d = data;
  const free = (s) => Math.max(0, s.most_on - s.on);
  $("servers").textContent = d.servers.map((s) => !s.updated ? fmt(T.old_server, s.name)
    : s.most_on == null ? fmt(T.no_answer, s.name) : fmt(T.room, s.name, s.on, free(s))).join(" · ") || T.no_servers;
  $("new").disabled = !d.servers.some((s) => s.most_on != null);
  $("address-now").textContent = d.host || T.no_address;
  if (document.activeElement !== $("host")) $("host").value = d.host;
  $("caddy").textContent = `${d.host || "apps.example.com"} {\n\treverse_proxy 127.0.0.1:8789\n}`;
  $("accounts-now").textContent = d.accounts.map((a) => a.name).join(", ") || T.no_accounts;
  $("accounts-list").innerHTML = d.accounts.map((a) => `<p class="row"><span class="mono">${esc(a.name)}</span> <span class="small muted">${esc(a.key ? T.has_key : T.no_key)}</span> <button type="button" class="small danger" data-account="${esc(a.name)}">${esc(T.take_out)}</button></p>`).join("");
  paintRemoved();
  const lost = d.lost.map((l) => `<section class="card"><div class="row"><h2>/${esc(l.name)}</h2> <span class="muted">${esc(l.server)}</span></div>
    <p class="small ${l.gone ? "warn" : "muted"}">${esc(l.gone ? T.lost : T.not_read)}</p>
    ${l.gone ? `<button type="button" class="small" data-act="forget" data-server="${esc(l.server)}" data-name="${esc(l.name)}">${esc(T.forget)}</button>` : ""}</section>`);
  const order = d.apps.slice().sort((a, b) => a.name.localeCompare(b.name));
  const html = (d.host || !d.apps.length ? "" : `<div class="flash warn">${esc(T.set_address)}</div>`)
    + order.map(card).join("") + lost.join("")
    + (order.length + lost.length ? "" : `<section class="card empty"><p class="muted">${esc(T.none)}</p></section>`);
  // A log's end left open, a focused button: only what changed is redrawn.
  if (html !== painted && !$("apps").querySelector("details[open]")) { $("apps").innerHTML = html; painted = html; }
}

/** Asked after the list, once a while: the panel asks GitHub hourly. */
let looked = "";
async function look() {
  const repos = [...new Set(data.apps.filter((a) => a.code?.commit).map((a) => a.code.from))].sort().slice(0, 20).join(",");
  const now = `${Math.floor(Date.now() / 600_000)} ${repos}`;
  if (!repos || now === looked) return;
  looked = now;
  const r = await request(`/api/web/apps/newer?${new URLSearchParams({ repos })}`);
  // Not said: the card says nothing of it.
  if (r.ok) { commits = r.data.commits; paint(); }
}
let reading = false, soon = 0;
async function load() {
  if (reading) return;
  reading = true;
  const r = await request("/api/web/apps").finally(() => { reading = false; });
  if (!r.ok) { if (r.status !== 401) notify(said(r), "bad", { key: "apps" }); return; }
  const first = !data;
  data = r.data;
  paint();
  look();
  if (first && !data.host) $("address").open = true;
  // Something is being done, which is when someone looks: soon again.
  clearTimeout(soon);
  if (data.apps.some((a) => a.state === "changing" || a.state === "starting") || !data.servers.length) soon = setTimeout(load, 2000);
}

function flash(id, text) { $(id).hidden = !text; $(id).textContent = text || ""; if (text) $(id).scrollIntoView({ block: "nearest" }); }

/** What a form says of who may enter. */
function accessOf(form) {
  const open = form.elements.access.value === "open";
  const most = Number(form.elements.at_once?.value) || undefined;
  return open ? { open: true, at_once: most } : { user: form.elements.user.value.trim(), password: form.elements.password.value, at_once: most };
}
for (const id of ["app-form", "access-form"]) {
  $(id).addEventListener("change", (e) => {
    if (e.target.name === "access") $(id).querySelector("[data-login]").hidden = e.target.value === "open";
  });
}

/** `NAME=value` a line; a line with no `=` is said, not guessed. */
function envOf(text) {
  const env = {};
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    const at = line.indexOf("=");
    if (at < 1) throw new Error(fmt(T.bad_env, line.trim()));
    env[line.slice(0, at).trim()] = line.slice(at + 1);
  }
  return env;
}
/** One argument a line. */
const commandOf = (text) => text.split("\n").map((l) => l.trim()).filter(Boolean);
/** What lets this image in: its repository, without tag or digest. */
const LIGHT = "ghcr.io/nailtongomes/shutup-and-run-python"; // what code runs in
const repository = (image) => image.split("@")[0].replace(/:[^:/]+$/, "");

let editing = null;
function defaults() {
  const s = data.servers.find((x) => x.name === $("app-form").elements.server.value);
  const f = $("app-form").elements, d = s?.defaults;
  if (editing || !d) return;
  f.cpu.max = s.cpus;
  f.cpu.value = d.cpu > s.cpus ? s.cpus : d.cpu;
  f.memory.value = Math.round(d.memory_bytes / MB);
  f.data_max.value = Math.round(d.data_max_bytes / MB);
  f.upload_max.value = Math.round(d.upload_max_bytes / MB);
  diskShown(d.disk_max_bytes);
}
/** A server before 1.7.0 has no such limit, and refuses the word. */
function diskShown(most) {
  $("f-disk").hidden = most == null;
  $("app-form").elements.disk_max.value = most == null ? "" : Math.round(most / MB);
}
/** The field of what runs: a repository or an image. */
function fromShown() {
  const form = $("app-form"), from = form.elements.from.value;
  for (const el of form.querySelectorAll("[data-from]")) el.hidden = el.dataset.from !== from;
  for (const name of ["repo", "image"]) form.elements[name].required = name === from;
}
function nameShown() {
  const name = $("app-form").elements.name.value.trim();
  $("f-link").textContent = name && data.host ? `${data.host}/${name}` : "";
}
function openForm(app) {
  editing = app || null;
  const form = $("app-form"), f = form.elements;
  form.reset();
  flash("app-flash", "");
  form.querySelector("[data-login]").hidden = false;
  for (const el of form.querySelectorAll(".only-new")) el.hidden = !!app;
  f.name.required = !app;
  $("app-title").textContent = app ? fmt(T.change_title, app.name) : T.new_title;
  $("app-ok").textContent = app ? T.change_ok : T.publish_ok;
  $("f-env-now").innerHTML = app?.env.length ? `<p class="small muted">${esc(T.env_now)}</p>` + app.env.map((name) =>
    `<label class="small"><input type="checkbox" name="env_remove" value="${esc(name)}"> <span class="mono">${esc(name)}</span></label>`).join(" ") : "";
  f.from.value = app && !app.code ? "image" : "repo";
  fromShown();
  if (app) {
    f.image.value = app.code ? "" : app.image;
    f.repo.value = app.code?.from || "";
    f.port.value = app.port ?? "";
    f.command.value = (app.command || []).join("\n");
    f.cpu.value = app.cpu;
    f.memory.value = Math.round(app.memory_bytes / MB);
    f.data_max.value = Math.round(app.data_max_bytes / MB);
    f.upload_max.value = Math.round(app.upload_max_bytes / MB);
    diskShown(app.disk_max_bytes ?? data.servers.find((s) => s.name === app.server)?.defaults?.disk_max_bytes);
  } else {
    const can = data.servers.filter((s) => s.most_on != null);
    const best = can.slice().sort((a, b) => (b.most_on - b.on) - (a.most_on - a.on))[0];
    f.server.innerHTML = can.map((s) => `<option value="${esc(s.name)}"${s === best ? " selected" : ""}>${esc(fmt(T.server_room, s.name, Math.max(0, s.most_on - s.on)))}</option>`).join("");
    defaults();
    nameShown();
  }
  openDialog($("app-dialog"));
}
$("app-form").elements.server.addEventListener("change", defaults);
$("app-form").elements.name.addEventListener("input", nameShown);
$("f-from").addEventListener("change", fromShown);

/** What the form asks for: a new app, or only what changed of one. */
function wanted() {
  const f = $("app-form").elements, app = editing;
  const out = {};
  const put = (key, value, now) => { if (!app || String(value) !== String(now)) out[key] = value; };
  // Sent always: the same name again brings what is under it now.
  const from = f.from.value;
  out[from] = f[from].value.trim();
  if (f.port.value) put("port", Number(f.port.value), app?.port);
  const command = commandOf(f.command.value);
  if (command.length || app?.command) put("command", command, (app?.command || []));
  for (const [key, field, now] of [["memory", f.memory, app?.memory_bytes], ["data_max", f.data_max, app?.data_max_bytes], ["upload_max", f.upload_max, app?.upload_max_bytes], ["disk_max", f.disk_max, app?.disk_max_bytes]]) {
    if (field.value) put(key, `${field.value}m`, now == null ? "" : `${Math.round(now / MB)}m`);
  }
  if (f.cpu.value) put("cpu", Number(f.cpu.value), app?.cpu);
  const env = envOf(f.env.value);
  if (Object.keys(env).length) out.env = env;
  const gone = [...$("f-env-now").querySelectorAll("input:checked")].map((el) => el.value);
  if (gone.length) out.env_remove = gone;
  return out;
}

$("app-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = $("app-form"), f = form.elements, app = editing;
  let want;
  try { want = wanted(); } catch (e) { flash("app-flash", e.message); return; }
  const server = app ? app.server : f.server.value;
  const send = () => app ? request("/api/web/apps/change", { body: { server, name: app.name, change: want } })
    : request("/api/web/apps", { body: { server, app: { name: f.name.value.trim(), ...want }, access: accessOf(form) } });
  $("app-ok").disabled = true;
  flash("app-flash", "");
  let r = await send();
  if (r.data?.code === "APP_IMAGE_NOT_ALLOWED") {
    const entry = want.image ? repository(want.image) : LIGHT;
    if (await ask({ text: fmt(T.confirm_allow, entry, server), ok: T.allow })) {
      const let_in = await request("/api/permissions/set", { body: { name: server, add: [entry] } });
      r = let_in.ok ? await send() : let_in;
    }
  }
  $("app-ok").disabled = false;
  if (!r.ok) { flash("app-flash", said(r)); return; }
  $("app-dialog").close();
  notify(app ? fmt(T.changing, app.name) : fmt(T.publishing, f.name.value.trim()));
  load();
});

function openAccess(app) {
  const form = $("access-form"), f = form.elements;
  form.reset();
  flash("access-flash", "");
  form.dataset.server = app.server;
  form.dataset.name = app.name;
  const login = !app.published || !!app.user;
  f.access.value = login ? "login" : "open";
  form.querySelector("[data-login]").hidden = !login;
  f.user.value = app.user || "";
  f.at_once.value = app.at_once ?? 64;
  $("access-title").textContent = fmt(T.access_title, app.name);
  $("access-password").textContent = app.user ? T.f_password_keep : T.f_password;
  openDialog($("access-dialog"));
}
$("access-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = $("access-form"), { server, name } = form.dataset;
  const access = accessOf(form);
  const was = find(server, name);
  // One that came back may have had a login: what it had is forgotten.
  if (access.open && (was?.user || !was?.published) && !(await ask({ text: fmt(T.confirm_open, name), ok: T.open_it, danger: true }))) return;
  const r = await request("/api/web/apps/access", { body: { server, name, access } });
  if (!r.ok) { flash("access-flash", said(r)); return; }
  $("access-dialog").close();
  notify(T.saved);
  load();
});

async function readLog(server, name) {
  const r = await request(`/api/web/apps/log?${new URLSearchParams({ server, name })}`);
  const box = $("log-text");
  box.textContent = r.ok ? r.data.answer.log || T.log_empty : said(r);
  box.scrollTop = box.scrollHeight;
}
let logging = null;
$("log-again").addEventListener("click", () => readLog(...logging));

$("apps").addEventListener("click", async (event) => {
  const el = event.target.closest("button[data-act]");
  if (!el) return;
  const { act, server, name } = el.dataset, app = find(server, name);
  if (act === "change") return openForm(app);
  if (act === "access") return openAccess(app);
  if (act === "log") {
    logging = [server, name];
    $("log-title").textContent = fmt(T.log_title, name);
    $("log-text").textContent = "…";
    openDialog($("log-dialog"));
    return readLog(server, name);
  }
  if (act === "data") {
    if (app.on && !(await ask({ text: fmt(T.confirm_data, name), ok: T.download }))) return;
    const r = await fetch(`/api/web/apps/data?${new URLSearchParams({ server, name })}`, { cache: "no-store" }).catch(() => null);
    if (!r?.ok || !r.headers.has("content-disposition")) {
      const a = await r?.json().catch(() => null);
      return notify([a?.error, a?.hint].filter(Boolean).join(" ") || T.not_downloaded, "bad");
    }
    const missed = Number(r.headers.get("x-shur-missed"));
    if (missed) notify(fmt(T.data_missed, missed), "warn");
    const link = document.createElement("a");
    link.href = URL.createObjectURL(await r.blob());
    link.download = `${name}.zip`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
    return;
  }
  if (act === "stop" && app.on && app.state !== "changing" && !(await ask({ text: fmt(T.confirm_stop, name), ok: T.stop }))) return;
  if (act === "back") {
    const differs = (app.before.differs || []).filter((key) => T["d_" + key]).map((key) => T["d_" + key]).join(", ");
    if (!(await ask({ text: fmt(T.confirm_back, name, versionOf(app.before)) + (differs ? ` ${fmt(T.back_differs, differs)}` : ""), ok: T.back_version }))) return;
  }
  // A server before 1.7.0 keeps nothing of it.
  const kept = data.servers.find((s) => s.name === server)?.defaults?.disk_max_bytes != null;
  if (act === "remove" && !(await ask({ text: fmt(kept ? T.confirm_remove_kept : T.confirm_remove, name), ok: T.remove, danger: true, typed: name }))) return;
  el.disabled = true;
  const r = await request("/api/web/apps/act", { body: { server, name, act } });
  if (!r.ok) notify(said(r), "bad");
  el.disabled = false;
  load();
});

$("removed-list").addEventListener("click", async (event) => {
  const el = event.target.closest("button[data-act]");
  if (!el) return;
  const { act, server, name, id } = el.dataset;
  const was = data.removed.find((app) => app.id === id && app.server === server);
  if (act === "end" && !(await ask({ text: fmt(T.confirm_end, name), ok: T.end, danger: true, typed: name }))) return;
  el.disabled = true;
  const r = await request("/api/web/apps/act", { body: { server, name, act, id } });
  el.disabled = false;
  if (!r.ok) return notify(said(r), "bad");
  if (act === "end") return load();
  // Back and stopped: on again if it was, and with an address once it is
  // said who may enter.
  const on = was?.was_on ? await request("/api/web/apps/act", { body: { server, name, act: "start" } }) : null;
  if (on && !on.ok) notify(said(on), "bad"); else notify(fmt(T.restored, name), "ok");
  await load();
  const app = find(server, name);
  if (app && !app.published) openAccess(app);
});

$("new").addEventListener("click", () => openForm(null));
$("host-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const host = $("host").value.trim();
  if (data.host && host !== data.host && data.apps.length && !(await ask({ text: fmt(T.confirm_host, data.host), ok: T.save, danger: true }))) return;
  const r = await request("/api/web/apps/host", { body: { host } });
  if (!r.ok) return notify(said(r), "bad");
  notify(T.saved);
  $("host").blur();
  load();
});
$("account-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = $("account-form"), f = form.elements;
  const r = await request("/api/web/apps/account", { body: { name: f.name.value.trim(), key: f.key.value.trim() } });
  if (!r.ok) return notify(said(r), "bad");
  form.reset();
  notify(T.saved);
  load();
});
$("accounts-list").addEventListener("click", async (event) => {
  const name = event.target.closest("[data-account]")?.dataset.account;
  if (!name || !(await ask({ text: fmt(T.confirm_account, name), ok: T.take_out, danger: true }))) return;
  const r = await request("/api/web/apps/account", { body: { name, remove: true } });
  if (!r.ok) return notify(said(r), "bad");
  load();
});
for (const dialog of document.querySelectorAll("dialog")) {
  for (const el of dialog.querySelectorAll("[data-close]")) el.addEventListener("click", () => dialog.close());
}
every(load, 15);
