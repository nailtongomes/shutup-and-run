// A Windows server's own scripts.
import { $, ask, bytes, esc, fmt, openDialog, store, when } from "/ui/core.js";
import { call, download, note, outcome, resultOf, selected, serverName, shownName, state, T } from "/page/state.js";
import { openPush, repeatButton } from "/page/push.js";
import { refresh, selectServer } from "/page/fleet.js";

// ---- a Windows server's own scripts (0.3.16)

const isScript = (t) => typeof t.request?.image === "string" && t.request.image.startsWith("local:");
const scriptServers = () => (state.servers || []).filter((s) => s.health?.local_scripts);
export let scripts = { server: null, list: [], image: null, saved: null, visit: 0, last: {} };
// The file name an address gives, as the server reads it.
function fileOf(url) {
  try { return decodeURIComponent(new URL(url).pathname.split("/").pop()); } catch (_) { return ""; }
}

/** The arguments of one line: spaces apart, quotes around one that has them. */
function splitArgs(line) {
  const out = [];
  let word = null, quote = "";
  for (const c of line) {
    if (quote) { if (c === quote) quote = ""; else word += c; }
    else if (c === '"' || c === "'") { quote = c; word ??= ""; }
    else if (/\s/.test(c)) { if (word !== null) out.push(word); word = null; }
    else word = (word ?? "") + c;
  }
  if (quote) return null;
  if (word !== null) out.push(word);
  return out;
}
const joinArgs = (args) => (args || []).map((a) => !/[\s"']/.test(a) && a ? a
  : a.split('"').map((part) => part ? `"${part}"` : "").join(`'"'`) || '""').join(" ");

// The owner's own folder: this browser remembers it, the machine alone sets it.
export const OWN_FOLDER = "monitor.scripts_folder";
/** A Windows folder that fits in quotes in any terminal, or null (src/local.rs). */
export function ownFolder(text) {
  const path = text.trim().replaceAll("/", "\\").replace(/\\+$/, "");
  return /^[A-Za-z]:(\\[\p{L}\p{N} ._()-]+)+$/u.test(path) && !path.split("\\").includes("..") ? path : null;
}
function ownFolderLine() {
  const text = $("scripts-own-path").value, path = ownFolder(text);
  $("scripts-own-line").value = path ? `shutup-and-run config set local_scripts "${path}" --apply` : "";
  $("scripts-own-copy").disabled = !path;
  $("scripts-own-copy").textContent = T.i_copy;
  const wrong = !path && text.trim();
  $("scripts-own-note").className = wrong ? "small bad" : "small muted";
  $("scripts-own-note").textContent = wrong ? T.scripts_own_bad : T.scripts_own_note;
  if (path) store.set(OWN_FOLDER, path);
}

export async function openScripts(server) {
  const visit = scripts.visit + 1;
  scripts = { server, list: [], image: null, saved: null, visit, last: {} };
  $("scripts-title").textContent = fmt(T.scripts_title, shownName(server));
  $("scripts-folder").textContent = "…";
  $("scripts-error").hidden = true;
  $("scripts-search").value = "";
  $("scripts-list").replaceChildren();
  $("scripts-results").replaceChildren();
  showScriptForm(false);
  $("scripts-outputs").open = false;
  paintSaved();
  $("scripts-own").open = !(state.servers || []).find((s) => s.name === server)?.health?.local_scripts;
  $("scripts-own-path").value = store.get(OWN_FOLDER) || "";
  ownFolderLine();
  $("scripts-fetch").open = false;
  $("scripts-fetch-form").reset();
  serverBoxes("scripts-fetch-servers", [server]);
  note("scripts-fetch-msg", "");
  openDialog($("scripts-dialog"));
  await readScripts(visit);
}
export async function readScripts(visit) {
  // The servers of the saved commands too: each says when it last ran one.
  const others = new Set(savedScripts().flatMap(savedOn));
  others.delete(scripts.server);
  for (const s of scriptServers()) {
    if (others.has(s.name)) call("/api/scripts", { name: s.name }).then((r) => {
      if (visit !== scripts.visit || !r.ok || !r.data.ok) return;
      keepLast(s.name, r.data.answer?.scripts);
      paintSaved();
    });
  }
  const r = await call("/api/scripts", { name: scripts.server });
  if (visit !== scripts.visit) return;
  const answer = r.data.answer || {};
  if (!r.ok || !r.data.ok) {
    $("scripts-folder").textContent = "";
    $("scripts-error").textContent = [r.data.error, r.data.hint].filter(Boolean).join(" — ");
    $("scripts-error").hidden = false;
    return;
  }
  scripts.list = answer.scripts || [];
  keepLast(scripts.server, scripts.list);
  paintSaved();
  $("scripts-folder").textContent = [fmt(T.scripts_folder, answer.folder),
    answer.skipped ? fmt(T.scripts_skipped, answer.skipped) : "", answer.truncated ? T.scripts_more : ""].filter(Boolean).join(" ");
  paintScripts();
}
// The files its scripts left in the one folder the machine gives (0.4.1).
$("scripts-outputs").addEventListener("toggle", async (event) => {
  if (!event.target.open) return;
  const visit = scripts.visit, server = scripts.server;
  $("outputs-folder").textContent = "…";
  $("outputs-list").replaceChildren();
  note("outputs-msg", "");
  const r = await call("/api/outputs", { name: server });
  if (visit !== scripts.visit) return;
  const answer = r.data.answer || {}, files = answer.files || [];
  if (!r.ok || !r.data.ok) {
    $("outputs-folder").textContent = "";
    return note("outputs-msg", [r.data.error, r.data.hint].filter(Boolean).join(" — "), "warn");
  }
  $("outputs-folder").textContent = [fmt(T.outputs_folder, answer.folder),
    answer.skipped ? fmt(T.outputs_skipped, answer.skipped) : "", answer.truncated ? T.outputs_more : ""].filter(Boolean).join(" ");
  $("outputs-list").innerHTML = files.length ? `<table class="scripts"><tbody>${files.map((f) => `<tr><td><span class="mono">${esc(f.name)}</span><br><span class="small muted">${esc(when(f.modified_at))} · ${esc(bytes(f.bytes))}</span></td>
      <td><button type="button" class="small" data-output="${esc(f.name)}" aria-label="${esc(T.scripts_fetch_go)} ${esc(f.name)}">${esc(T.scripts_fetch_go)}</button></td></tr>`).join("")}</tbody></table>`
    : `<p class="muted small">${esc(T.outputs_none)}</p>`;
});
$("outputs-list").addEventListener("click", async (event) => {
  const el = event.target.closest("[data-output]");
  if (!el) return;
  const visit = scripts.visit, file = el.dataset.output;
  const say = (text, tone) => { if (visit === scripts.visit) note("outputs-msg", text, tone); };
  el.disabled = true;
  await takeFile("/api/outputs/file", { name: scripts.server, file }, file, say);
  el.disabled = false;
});
export const refusal = (said, status) => [said.error && said.error !== "null" ? said.error : `HTTP ${said.status || status}`, said.hint].filter(Boolean).join(" — ");
/** One file of a server, to this computer: it passes through the monitor. */
export async function takeFile(path, body, file, say) {
  say(fmt(T.outputs_getting, file), "muted");
  try {
    const r = await fetch(path, { method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    if (r.ok && r.headers.get("content-type") === "application/octet-stream") {
      const missed = Number(r.headers.get("x-shur-missed"));
      download(await r.blob(), file.split("/").pop());
      say(fmt(T.outputs_got, file) + (missed ? ` ${fmt(T.files_missed, missed)}` : ""), missed ? "warn" : "ok");
    } else say(refusal(await r.json().catch(() => ({})), r.status), "bad");
  } catch (_) { say(fmt(T.outputs_cut, file), "bad"); }
}
const savedScripts = () => (state.templates || []).filter(isScript);
const savedOn = (t) => t.servers?.length ? t.servers : [t.server || scripts.server];
function keepLast(server, list) {
  scripts.last[server] = new Map((list || []).filter((s) => s.last).map((s) => [s.image.toLowerCase(), s.last]));
}
// A script's newest job on a server, a click away from its log.
function lastRun(last, server, text = "") {
  const how = last.ended_at == null ? ["warn", T.scripts_last_running]
    : resultOf(last) === "ok" ? ["ok", T.scripts_last_ok] : resultOf(last) === "cancelled" ? ["muted", T.scripts_last_cancelled] : ["bad", `${T.scripts_last_bad} (${outcome(last)})`];
  return `<button type="button" class="link small ${how[0]}" data-log="${esc(last.id)}" data-server="${esc(server)}">${esc(text + how[1])}${last.ended_at == null ? "" : " ·"} ${esc(when(last.ended_at ?? last.started_at))}</button>`;
}
// One box per server that runs its own scripts, the ones of `on` ticked.
function serverBoxes(id, on) {
  $(id).querySelectorAll("label").forEach((el) => el.remove());
  $(id).insertAdjacentHTML("beforeend", scriptServers().map((s) => `<label class="choice"><input type="checkbox" name="server" value="${esc(s.name)}"${on.includes(s.name) ? " checked" : ""}><span>${esc(serverName(s))}</span></label>`).join(""));
}
const boxesOn = (id) => [...$(id).querySelectorAll("input:checked")].map((el) => el.value);
// A line per server under the dialog's lists: `say(i, text, class)` changes one.
function serverLines(servers) {
  $("scripts-results").innerHTML = `<table class="scripts"><tbody>${servers.map((name, i) => `<tr data-row="${i}"><td>${esc(shownName(name))}</td><td class="state">${esc(T.scripts_sending)}</td><td class="act"></td></tr>`).join("")}</tbody></table>`;
  const rows = [...$("scripts-results").querySelectorAll("tr")];
  return { rows, say: (i, text, cls) => { const cell = rows[i].querySelector(".state"); cell.className = "state " + (cls || ""); cell.textContent = text; } };
}
function paintScripts() {
  const q = $("scripts-search").value.trim().toLowerCase();
  const rows = scripts.list.map((s, i) => ({ ...s, i })).filter((s) => s.name.toLowerCase().includes(q));
  $("scripts-list").innerHTML = rows.length ? `<table class="scripts"><tbody>${rows.map((s) => `<tr><td><span class="mono">${esc(s.name)}</span><br><span class="small muted">${esc(when(s.modified_at))} · ${esc(bytes(s.bytes))}</span>${s.last ? `<br>${lastRun(s.last, scripts.server)}` : ""}</td>
      <td>${s.previous ? `<button type="button" class="small" data-script-undo="${s.i}" aria-label="${esc(T.scripts_undo)} ${esc(s.name)}">${esc(T.scripts_undo)}</button> ` : ""}<button type="button" class="small" data-script-replace="${s.i}" aria-label="${esc(T.scripts_replace_one)} ${esc(s.name)}">${esc(T.scripts_replace_one)}</button> <button type="button" class="small" data-script-run="${s.i}" aria-label="${esc(T.scripts_go)} ${esc(s.name)}">${esc(T.scripts_run)}</button></td></tr>`).join("")}</tbody></table>`
    : `<p class="muted small">${esc(T.scripts_none)}</p>`;
}
export function paintSaved() {
  const saved = savedScripts();
  const ran = (t) => savedOn(t).map((name) => [name, scripts.last[name]?.get(t.request.image.toLowerCase())]).filter(([, last]) => last)
    .map(([name, last]) => `<br>${lastRun(last, name, shownName(name) + ": ")}`).join("");
  $("scripts-saved").innerHTML = saved.length ? `<table class="scripts"><tbody>${saved.map((t) => `<tr><td><strong>${esc(t.name)}</strong>${t.note ? `<br><span class="small">${esc(t.note)}</span>` : ""}
      <br><span class="mono small muted">${esc([t.request.image.slice(6), joinArgs(t.request.command)].join(" "))}</span>${ran(t)}</td>
      <td><button type="button" class="small" data-script-saved="${esc(t.name)}" aria-label="${esc(T.scripts_go)} ${esc(t.name)}">${esc(T.scripts_run)}</button>
        <button type="button" class="small danger" data-script-delete="${esc(t.name)}" aria-label="${esc(T.scripts_delete)} ${esc(t.name)}">${esc(T.scripts_delete)}</button></td></tr>`).join("")}</tbody></table>`
    : `<p class="muted small">${esc(T.scripts_saved_none)}</p>`;
}
// Another version of a script of the list: its name goes in the form.
$("scripts-list").addEventListener("click", (event) => {
  const script = scripts.list[event.target.closest("[data-script-replace]")?.dataset.scriptReplace];
  if (!script) return;
  const form = $("scripts-fetch-form").elements;
  $("scripts-fetch").open = true;
  form.as.value = script.name;
  form.url.focus();
  form.url.scrollIntoView({ block: "center" });
});
function showScriptForm(on) {
  $("scripts-lists").hidden = $("scripts-own").hidden = on;
  $("scripts-outputs").hidden = on || (state.servers || []).find((s) => s.name === scripts.server)?.health?.local_outputs === undefined;
  $("scripts-form").hidden = !on;
}
export function scriptForm(image, saved) {
  if (!image) return;
  scripts.image = image;
  scripts.saved = saved || null;
  const form = $("scripts-form").elements;
  $("scripts-chosen").textContent = image.slice(6);
  form.args.value = saved ? joinArgs(saved.request.command) : "";
  form.minutes.value = Math.max(1, Math.round((saved?.request.timeout_secs || 3600) / 60));
  form.name.value = saved?.name || "";
  form.note.value = saved?.note || "";
  form.overlap.checked = !!saved?.overlap;
  serverBoxes("scripts-servers", saved ? savedOn(saved) : [scripts.server]);
  $("scripts-results").replaceChildren();
  note("scripts-msg", "");
  showScriptForm(true);
  form.args.focus();
}
// The form's request and servers, or null with the reason beside the buttons.
function scriptAsked() {
  const form = $("scripts-form").elements;
  const command = splitArgs(form.args.value);
  const servers = boxesOn("scripts-servers");
  const problem = !command ? T.scripts_quotes : !servers.length ? T.scripts_pick : "";
  note("scripts-msg", problem, "bad");
  if (problem || !$("scripts-form").reportValidity()) return null;
  const request = { ...(scripts.saved?.request || {}), image: scripts.image, timeout_secs: Number(form.minutes.value) * 60 };
  delete request.command;
  if (command.length) request.command = command;
  if (!request.job_key) request.job_key = scripts.image.slice(6).replace(/[^A-Za-z0-9._-]+/g, "_").slice(-60) + "-{run}";
  return { request, servers, overlap: form.overlap.checked };
}
const SCRIPT_FAILS = 5;
const logButton = (id, server) => `<button type="button" class="small" data-log="${esc(id)}" data-server="${esc(server)}">${esc(T.log)}</button>`;
$("scripts-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const asked = scriptAsked();
  if (!asked) return;
  const { request, servers, overlap } = asked;
  const visit = scripts.visit;
  const line = [scripts.image.slice(6), joinArgs(request.command)].join(" ").trim();
  if (!(await ask({ text: fmt(T.scripts_confirm, line, servers.map(shownName).join(", ")), ok: T.scripts_go }))) return;
  const send = $("scripts-form").querySelector("[type=submit]");
  send.disabled = true;
  const { rows, say } = serverLines(servers);
  const shown = () => scripts.visit === visit && $("scripts-dialog").open && rows[0].isConnected;
  const following = await Promise.all(servers.map(async (name, i) => {
    const r = await call("/api/push", { name, request, count: 1, alone: !overlap, required_env: scripts.saved?.required_env || {} });
    const job = r.ok && (r.data.jobs || [])[0];
    if (!job?.id || !r.data.accepted) {
      const p = r.data.first_problem || r.data;
      if (p.reason === "script_running") {
        say(i, T.scripts_running, "warn");
        if (p.running) rows[i].querySelector(".act").innerHTML = logButton(p.running, name);
        return null;
      }
      say(i, fmt(T.scripts_refused, p.reason === "image_not_present" ? T.scripts_not_there : [p.error || p.reason, p.hint].filter(Boolean).join(" — ") || r.status), "bad");
      return null;
    }
    say(i, T.scripts_queued, "warn");
    rows[i].querySelector(".act").innerHTML = logButton(job.id, name);
    return { i, name, id: job.id, fails: 0 };
  }));
  send.disabled = false;
  setTimeout(refresh, 1000);
  let open = following.filter(Boolean);
  // Each one's own result, while the person looks at them.
  while (open.length && shown()) {
    await new Promise((done) => setTimeout(done, 2000));
    if (document.hidden || !shown()) continue;
    open = (await Promise.all(open.map(async (f) => {
      const r = await call("/api/log", { name: f.name, id: f.id });
      const job = r.ok && r.data.ok && r.data.answer;
      if (!job) {
        if (++f.fails < SCRIPT_FAILS) return f;
        say(f.i, T.scripts_unread, "warn");
        return null;
      }
      f.fails = 0;
      if (job.status === "running") return f;
      const last = (job.logs || "").trimEnd().split("\n").pop().slice(0, 200);
      say(f.i, [outcome(job), last].filter(Boolean).join(" — "), resultOf(job) === "ok" ? "ok" : "bad");
      return null;
    }))).filter(Boolean);
  }
});
$("scripts-save").addEventListener("click", async () => {
  const asked = scriptAsked();
  if (!asked) return;
  const form = $("scripts-form").elements;
  const name = form.name.value.trim();
  if (!name) { note("scripts-msg", T.scripts_need_name, "bad"); form.name.focus(); return; }
  if (name !== scripts.saved?.name && state.templates.some((t) => t.name === name)
    && !(await ask({ text: fmt(T.scripts_replace, name), ok: T.save, danger: true }))) return;
  const r = await call("/api/templates", { name, note: form.note.value, servers: asked.servers, request: asked.request, count: 1, overlap: asked.overlap,
    required_env: scripts.saved?.required_env || {} });
  if (!r.ok) { note("scripts-msg", r.data.error, "bad"); return; }
  await refresh();
  scripts.saved = state.templates.find((t) => t.name === r.data.name) || null;
  paintSaved();
  note("scripts-msg", fmt(T.tpl_saved, r.data.name), "ok");
});
// The push form, with everything a task takes: a schedule, env, limits.
$("scripts-full").addEventListener("click", () => {
  const asked = scriptAsked();
  if (!asked) return;
  $("scripts-dialog").close();
  // The one it was opened on, when it is among those chosen.
  if (!selectServer(asked.servers.includes(selected) ? selected : asked.servers[0])) return;
  $("push-request").value = JSON.stringify(asked.request, null, 2);
  $("push-count").value = 1;
  repeatButton();
  openPush();
});
$("scripts-fetch-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = event.currentTarget;
  const url = form.elements.url.value.trim(), as = form.elements.as.value.trim().replaceAll("\\", "/");
  const servers = boxesOn("scripts-fetch-servers");
  note("scripts-fetch-msg", servers.length ? "" : T.scripts_pick, "bad");
  if (!servers.length) return;
  const { visit } = scripts;
  const send = form.querySelector("[type=submit]");
  send.disabled = true;
  // Who has one by that name now: said before it is replaced (0.4.2).
  const name = as || fileOf(url);
  const image = "local:" + name.toLowerCase();
  const there = (await Promise.all(servers.map(async (server) => {
    const r = await call("/api/scripts", { name: server });
    return r.ok && r.data.ok && (r.data.answer?.scripts || []).some((s) => s.image.toLowerCase() === image) ? server : null;
  }))).filter(Boolean);
  send.disabled = false;
  if (visit !== scripts.visit || !$("scripts-dialog").open) return;
  const text = [fmt(T.confirm_script_fetch, url, servers.map(shownName).join(", ")),
    there.length ? fmt(T.scripts_there, name, there.map(shownName).join(", ")) : "",
    /^http:/i.test(url) ? T.scripts_fetch_plain : ""].filter(Boolean).join("\n\n");
  if (!(await ask({ text, ok: there.length ? T.scripts_replace_go : T.scripts_fetch_go, danger: there.length > 0 }))) return;
  send.disabled = true;
  const { say } = serverLines(servers);
  await Promise.all(servers.map(async (name, i) => {
    const r = await call("/api/scripts/fetch", { name, url, ...(as ? { image: "local:" + as } : {}) });
    const done = r.ok && r.data.ok && r.data.answer;
    if (done) say(i, fmt(done.changed ? T.scripts_fetched : T.scripts_same, done.image.slice(6)) + (done.kept ? " — " + fmt(T.scripts_kept, done.kept) : ""), "ok");
    else say(i, fmt(T.scripts_not_fetched, [r.data.error, r.data.hint].filter(Boolean).join(" — ") || r.status), "bad");
  }));
  send.disabled = false;
  if (visit === scripts.visit) readScripts(visit);
});
$("scripts-back").addEventListener("click", () => { $("scripts-results").replaceChildren(); showScriptForm(false); });
$("scripts-search").addEventListener("input", paintScripts);
$("scripts-own-path").addEventListener("input", ownFolderLine);
$("scripts-own-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("scripts-own-line").value); $("scripts-own-copy").textContent = T.env_copied; } catch (_) { $("scripts-own-line").select(); }
});
$("scripts-close").addEventListener("click", () => $("scripts-dialog").close());
