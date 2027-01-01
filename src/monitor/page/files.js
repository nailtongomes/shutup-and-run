// The folders a server keeps for its robots, and the links to their files.
import { $, ask, bytes, esc, fmt, openDialog, when } from "/ui/core.js";
import { call, note, shownName, state, T } from "/page/state.js";
import { bar } from "/page/server.js";
import { refusal, takeFile } from "/page/scripts.js";

// ---- the folders a server keeps for its robots (1.1.0, `src/monitor/robot_files.rs`)

const FILES_SEND_MAX = 100 * 1024 ** 2;
const FILES_UNDO_DAYS = 7;
export const filesNear = (f) => !!f?.limit_bytes && f.used_bytes >= f.limit_bytes * 0.9;
// `robot` null is the shared folder; `path` the folders opened below it.
let robotFiles = { server: null, visit: 0, folders: null, robot: undefined, path: [], entries: [] };
const filesWho = () => robotFiles.robot === null ? { shared: true } : { robot: robotFiles.robot };
const filesPath = (name) => [...robotFiles.path, ...(name ? [name] : [])].join("/");
/** What a call says, only while the dialog is where it was asked from. */
function filesSay() {
  const visit = robotFiles.visit;
  return (text, tone) => { if (visit === robotFiles.visit) note("files-msg", text, tone); };
}
export async function openFiles(server) {
  robotFiles = { server, visit: robotFiles.visit + 1, folders: null, robot: undefined, path: [], entries: [] };
  const on = !!(state.servers || []).find((s) => s.name === server)?.health?.robot_files;
  $("files-set").hidden = $("files-old").hidden = true;
  $("files-title").textContent = fmt(T.files_title, shownName(server));
  $("files-off").hidden = on;
  $("files-use").textContent = on ? "…" : "";
  $("files-bar").replaceChildren();
  $("files-folders").replaceChildren();
  $("files-folders").hidden = $("files-links").hidden = false;
  $("files-open").hidden = true;
  $("files-links").replaceChildren();
  note("files-msg", "");
  openDialog($("files-dialog"));
  await Promise.all([on && readFolders(), readFilesSet(!on)]);
}
/** On or off, how much and for how many days: set here since server 1.3.0. */
async function readFilesSet(open) {
  const visit = robotFiles.visit;
  const r = await call("/api/files/settings", { name: robotFiles.server });
  if (visit !== robotFiles.visit) return;
  if (r.ok && r.data.ok) { paintFilesSet(r.data.answer); $("files-set").open = open; return; }
  // A server before it has no such route.
  if (r.data?.status === 404) $("files-old").hidden = false;
  else note("files-msg", refusal(r.data, r.status), "bad");
}
function paintFilesSet(f) {
  const form = $("files-set-form").elements, percent = f.max.endsWith("%"), unit = { g: 1, m: 1 / 1024 }[f.max.slice(-1)] || 1 / 1024 ** 3;
  $("files-set").hidden = false;
  $("files-off").hidden = f.on;
  form.on.checked = f.on;
  form.unit.setAttribute("aria-label", T.files_set_unit);
  form.unit.value = percent ? "%" : "g";
  filesUnit();
  form.max.value = percent ? f.max.slice(0, -1) : +(parseFloat(f.max) * unit).toFixed(2);
  form.days.value = f.days;
  $("files-set-room").textContent = [f.room_bytes == null ? "" : fmt(T.files_set_room, bytes(f.room_bytes)), T.files_set_note].filter(Boolean).join(" ");
}
function filesUnit() {
  const form = $("files-set-form").elements, percent = form.unit.value === "%";
  Object.assign(form.max, percent ? { min: "1", max: "90", step: "1" } : { min: "0.5", max: "", step: "any" });
}
$("files-set-form").elements.unit.addEventListener("change", () => {
  filesUnit();
  $("files-set-form").elements.max.value = $("files-set-form").elements.unit.value === "%" ? 20 : 0.5;
});
$("files-set-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = $("files-set-form").elements, visit = robotFiles.visit, on = form.on.checked;
  const max = form.unit.value === "%" ? `${form.max.value}%` : `${Math.round(form.max.value * 1024)}m`;
  if (!on && $("files-off").hidden && !(await ask({ text: fmt(T.confirm_files_off, shownName(robotFiles.server)), ok: T.files_turn_off, danger: true }))) return;
  if (visit !== robotFiles.visit) return;
  const r = await call("/api/files/set", { name: robotFiles.server, on, max, days: Number(form.days.value) });
  if (visit !== robotFiles.visit) return;
  if (!r.ok || !r.data.ok) return note("files-msg", refusal(r.data, r.status), "bad");
  paintFilesSet(r.data.answer);
  if (on) await readFolders(); else { $("files-use").textContent = ""; $("files-bar").replaceChildren(); $("files-folders").replaceChildren(); }
  if (visit === robotFiles.visit) note("files-msg", T.files_set_done, "ok");
});

async function readFolders() {
  const visit = robotFiles.visit;
  const r = await call("/api/files", { name: robotFiles.server });
  if (visit !== robotFiles.visit) return;
  readFileLinks();
  if (!r.ok || !r.data.ok) { $("files-use").textContent = ""; note("files-msg", refusal(r.data, r.status), "bad"); return; }
  const f = robotFiles.folders = r.data.answer;
  $("files-use").textContent = [f.used_bytes == null ? T.files_measuring : fmt(T.files_use, bytes(f.used_bytes), bytes(f.limit_bytes)),
    f.days ? fmt(T.files_days, f.days) : T.files_no_days, f.days && f.reads_kept === false ? T.files_no_reads : "", f.folder].filter(Boolean).join(" · ");
  $("files-bar").innerHTML = f.used_bytes == null ? "" : bar(f.used_bytes, f.limit_bytes, null, filesNear(f) ? "warn" : "ok");
  const size = (x) => x?.bytes == null ? "–" : `${bytes(x.bytes)} · ${fmt(T.files_count, x.files)}`;
  // A server before 1.8.0 has no zip, and deletes for good at once.
  const zips = f.undo_days !== undefined;
  const zip = (i, x, name) => zips && x?.files ? ` <button type="button" class="small" data-folder-zip="${i}" aria-label="${esc(T.files_zip)} ${esc(name)}">${esc(T.files_zip)}</button>` : "";
  const most = (x) => f.limit_bytes && x.bytes > f.limit_bytes / 2 ? `<br><span class="small warn">${esc(fmt(T.files_most, Math.round(x.bytes / f.limit_bytes * 100)))}</span>` : "";
  const open = (i, name) => `<button type="button" class="small" data-folder="${i}" aria-label="${esc(T.files_look)} ${esc(name)}">${esc(T.files_look)}</button>`;
  $("files-folders").innerHTML = `<table class="scripts"><tbody>
    <tr><td><strong>${esc(T.files_shared)}</strong><br><span class="small muted">${esc(T.files_shared_note)}<br>${esc(size(f.shared))}</span></td><td>${open(-1, T.files_shared)}${zip(-1, f.shared, T.files_shared)}</td></tr>
    ${f.robots.map((x, i) => `<tr><td><span class="mono">${esc(x.name)}</span>${x.job ? ` <span class="small ok">${esc(T.files_running)}</span>` : ""}<br>
      <span class="small muted">${esc(size(x))} · ${esc(x.last_used_at ? fmt(T.files_last, when(x.last_used_at)) : T.files_never)}</span>${most(x)}</td>
      <td>${open(i, x.name)}${zip(i, x, x.name)} <button type="button" class="small danger" data-folder-delete="${i}"${x.job ? ` disabled title="${esc(T.files_wait)}"` : ""} aria-label="${esc(T.scripts_delete)} ${esc(x.name)}">${esc(T.scripts_delete)}</button></td></tr>`).join("")}
    </tbody></table>${f.robots.length ? "" : `<p class="muted small">${esc(T.files_none)}</p>`}`;
  const gone = f.deleted || [];
  $("files-gone").hidden = !gone.length;
  $("files-gone-now").textContent = gone.length || "";
  $("files-gone-lead").textContent = fmt(T.files_gone_lead, f.undo_days || FILES_UNDO_DAYS);
  $("files-gone-list").innerHTML = `<table class="scripts"><tbody>${gone.map((x) => `<tr>
    <td><span class="mono">${esc([x.robot || T.files_shared, x.path].filter(Boolean).join(" / "))}${x.folder ? "/" : ""}</span><br><span class="small muted">${esc(`${fmt(T.files_gone_row, when(x.deleted_at), when(x.until))} · ${size(x)}`)}</span></td>
    <td><button type="button" class="small" data-back="${esc(x.id)}">${esc(T.files_restore)}</button> <button type="button" class="small danger" data-end="${esc(x.id)}">${esc(T.files_end)}</button></td></tr>`).join("")}</tbody></table>`;
}
$("files-gone-list").addEventListener("click", async (event) => {
  const el = event.target.closest("button"), d = el?.dataset, id = d?.back || d?.end;
  if (!id || (d.end && !(await ask({ text: T.confirm_files_end, ok: T.files_end, danger: true })))) return;
  const visit = robotFiles.visit;
  el.disabled = true;
  const r = await call("/api/files/deleted", { name: robotFiles.server, id, back: !!d.back });
  if (visit !== robotFiles.visit) return;
  const done = r.ok && r.data.ok;
  await readFolders();
  note("files-msg", done ? (d.back ? T.files_restored : T.files_deleted) : refusal(r.data, r.status), done ? "ok" : "bad");
});
/** What a delete does here: gone for good, or back for some days. */
const filesUndo = () => robotFiles.folders?.undo_days ? fmt(T.files_undo, robotFiles.folders.undo_days) : T.files_no_undo;
/** The links of this server's files that clients have (1.2.0): the web panel's. */
async function readFileLinks() {
  if (!state.web) return;
  const visit = robotFiles.visit;
  const r = await fetch("/api/web/downloads", { cache: "no-store" }).then((x) => x.json()).catch(() => null);
  if (visit === robotFiles.visit && r?.ok) paintFileLinks(r.links);
}
function paintFileLinks(links) {
  const rows = links.filter((l) => l.server === robotFiles.server && !l.sent);
  $("files-links").innerHTML = rows.length ? `<h3>${esc(T.files_links)}</h3><table class="scripts"><tbody>${rows.map((l) => {
    const live = l.state === "live";
    return `<tr><td><span class="mono">${esc([l.robot, l.path].filter(Boolean).join(" / "))}${l.zip ? ".zip" : ""}</span><br><span class="small muted"><span class="${live ? "ok" : ""}">${esc(T.files_link_state[l.state] || l.state)}</span> · ${esc(fmt(T.files_link_row, l.taken, l.downloads, when(l.until)))}${l.last ? ` · ${esc(fmt(T.files_link_last, when(l.last)))}` : ""}</span></td>
      <td><button type="button" class="small${live ? " danger" : ""}" data-link-end="${esc(l.id)}" data-live="${live}" data-path="${esc(l.path)}">${esc(live ? T.files_link_end : T.files_link_remove)}</button></td></tr>`;
  }).join("")}</tbody></table><p class="small"><a href="/share">${esc(T.files_links_more)}</a></p>` : "";
}
$("files-links").addEventListener("click", async (event) => {
  const d = event.target.closest("[data-link-end]")?.dataset;
  if (!d || (d.live === "true" && !(await ask({ text: fmt(T.confirm_files_link_end, d.path), ok: T.files_link_end, danger: true })))) return;
  const visit = robotFiles.visit;
  const r = await call("/api/web/downloads/end", { id: d.linkEnd });
  if (visit !== robotFiles.visit) return;
  if (r.ok) paintFileLinks(r.data.links); else readFileLinks();
  note("files-msg", r.ok ? T.files_link_ended : r.data.error || `HTTP ${r.status}`, r.ok ? "ok" : "bad");
});
/** The form of a new link, for a file or a whole folder. */
function linkForm(path, zip, name) {
  $("files-link").hidden = false;
  $("files-link").dataset.path = path;
  $("files-link").dataset.zip = zip;
  $("files-link-lead").textContent = fmt(zip ? T.files_link_lead_zip : T.files_link_lead, name);
  $("files-link-out").hidden = true;
  $("files-link-url").value = "";
  $("files-link").elements.password.value = "";
  $("files-link").elements.downloads.focus();
}
$("files-link").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = $("files-link").elements, visit = robotFiles.visit;
  const r = await call("/api/web/downloads", { name: robotFiles.server, robot: robotFiles.robot, path: $("files-link").dataset.path,
    zip: $("files-link").dataset.zip === "true", downloads: Number(form.downloads.value), days: Number(form.days.value), password: form.password.value || null });
  if (visit !== robotFiles.visit) return;
  if (!r.ok) return note("files-msg", r.data.error || `HTTP ${r.status}`, "bad");
  note("files-msg", "");
  form.password.value = "";
  $("files-link-url").value = r.data.link;
  $("files-link-out").hidden = false;
  $("files-link-url").select();
});
$("files-link-copy").addEventListener("click", async () => {
  $("files-link-url").select();
  try { await navigator.clipboard.writeText($("files-link-url").value); note("files-msg", T.files_link_copied, "ok"); } catch (_) { /* not allowed: it is selected */ }
});
/** The folder that `robotFiles` names now. */
async function readFolder() {
  const visit = ++robotFiles.visit, { robot, path } = robotFiles;
  const top = robot === null ? T.files_shared : robot;
  $("files-folders").hidden = $("files-links").hidden = $("files-set").hidden = $("files-gone").hidden = true;
  $("files-open").hidden = false;
  $("files-link").hidden = true;
  $("files-link-url").value = "";
  $("files-up").textContent = path.length ? T.files_up : T.files_all;
  $("files-where").textContent = [top, ...path].join(" / ");
  $("files-note").textContent = robot === null ? T.files_shared_note : T.files_keep_note;
  $("files-list").replaceChildren();
  $("files-send").value = "";
  $("files-send").disabled = true;
  const r = await call("/api/files/list", { name: robotFiles.server, ...filesWho(), path: filesPath() });
  if (visit !== robotFiles.visit) return;
  if (!r.ok || !r.data.ok) return note("files-msg", refusal(r.data, r.status), "bad");
  const { entries, skipped, truncated } = r.data.answer;
  robotFiles.entries = entries;
  // The folder of a robot that runs is read, and not changed.
  const busy = robotFiles.folders?.robots.find((x) => x.name === robot)?.job ? ` disabled title="${esc(T.files_wait)}"` : "";
  $("files-send").disabled = !!busy;
  const links = state.web && robot !== null;
  $("files-list").innerHTML = (entries.length ? `<table class="scripts"><tbody>${entries.map((x, i) => `<tr>
      <td><span class="mono">${esc(x.name)}${x.folder ? "/" : ""}</span><br><span class="small muted">${esc([when(x.modified_at), x.folder ? "" : bytes(x.bytes)].filter(Boolean).join(" · "))}</span></td>
      <td>${x.folder ? `<button type="button" class="small" data-entry-open="${i}" aria-label="${esc(T.files_look)} ${esc(x.name)}">${esc(T.files_look)}</button>`
    : `<button type="button" class="small" data-entry-take="${i}" aria-label="${esc(T.scripts_fetch_go)} ${esc(x.name)}">${esc(T.scripts_fetch_go)}</button>${links
      ? ` <button type="button" class="small" data-entry-link="${i}" aria-label="${esc(T.files_link)}: ${esc(x.name)}">${esc(T.files_link)}</button>` : ""}`}
        <button type="button" class="small danger" data-entry-delete="${i}"${busy} aria-label="${esc(T.scripts_delete)} ${esc(x.name)}">${esc(T.scripts_delete)}</button></td></tr>`).join("")}</tbody></table>`
    : `<p class="muted small">${esc(T.files_empty)}</p>`)
    + (entries.length && robotFiles.folders?.undo_days !== undefined ? `<p><button type="button" class="small" data-zip>${esc(T.files_zip)}</button>${links ? ` <button type="button" class="small" data-zip-link>${esc(T.files_link_folder)}</button>` : ""}</p>` : "")
    + (skipped || truncated ? `<p class="muted small">${esc([skipped ? fmt(T.files_skipped, skipped) : "", truncated ? T.outputs_more : ""].filter(Boolean).join(" "))}</p>` : "");
}
$("files-close").addEventListener("click", () => $("files-dialog").close());
$("files-up").addEventListener("click", () => {
  note("files-msg", "");
  if (robotFiles.path.length) { robotFiles.path.pop(); readFolder(); return; }
  robotFiles.visit++;
  $("files-open").hidden = true;
  $("files-folders").hidden = $("files-links").hidden = false;
  readFolders();
  readFilesSet(false);
});
async function deleteFiles(body, text, again) {
  if (!(await ask({ text, ok: T.do_delete, danger: true }))) return;
  const visit = robotFiles.visit;
  const r = await call("/api/files/delete", { name: robotFiles.server, ...body });
  if (visit !== robotFiles.visit) return;
  const done = r.ok && r.data.ok;
  await again();
  note("files-msg", done ? (r.data.answer.undo_days ? fmt(T.files_deleted_kept, r.data.answer.undo_days) : T.files_deleted) : refusal(r.data, r.status), done ? "ok" : "bad");
}
$("files-folders").addEventListener("click", (event) => {
  const d = event.target.closest("button")?.dataset;
  if (d?.folder !== undefined) {
    robotFiles.robot = d.folder === "-1" ? null : robotFiles.folders.robots[d.folder].name;
    robotFiles.path = [];
    note("files-msg", "");
    readFolder();
  } else if (d?.folderDelete !== undefined) {
    const robot = robotFiles.folders.robots[d.folderDelete].name;
    deleteFiles({ robot }, fmt(T.confirm_files_all, robot, shownName(robotFiles.server), filesUndo()), readFolders);
  } else if (d?.folderZip !== undefined) {
    const robot = d.folderZip === "-1" ? null : robotFiles.folders.robots[d.folderZip].name;
    zipFiles(event.target.closest("button"), robot, "");
  }
});
/** A folder and all in it, as one file. */
async function zipFiles(el, robot, path) {
  el.disabled = true;
  const who = robot === null ? { shared: true } : { robot };
  const file = [robot ?? T.files_shared, path].filter(Boolean).join("-").replace(/[\\/:*?"<>|]/g, "-");
  await takeFile("/api/files/zip", { name: robotFiles.server, ...who, path }, `${file}.zip`, filesSay());
  el.disabled = false;
}
$("files-list").addEventListener("click", async (event) => {
  const el = event.target.closest("button"), d = el?.dataset;
  if (d?.zip !== undefined) return zipFiles(el, robotFiles.robot, filesPath());
  if (d?.zipLink !== undefined) return linkForm(filesPath(), true, robotFiles.path.at(-1) || robotFiles.robot);
  const entry = robotFiles.entries[d?.entryOpen ?? d?.entryTake ?? d?.entryLink ?? d?.entryDelete];
  if (!entry) return;
  if (d.entryOpen !== undefined) {
    robotFiles.path.push(entry.name);
    note("files-msg", "");
    readFolder();
  } else if (d.entryTake !== undefined) {
    el.disabled = true;
    await takeFile("/api/files/file", { name: robotFiles.server, ...filesWho(), path: filesPath(entry.name) }, entry.name, filesSay());
    el.disabled = false;
  } else if (d.entryLink !== undefined) {
    linkForm(filesPath(entry.name), false, entry.name);
  } else {
    deleteFiles({ ...filesWho(), path: filesPath(entry.name) }, fmt(entry.folder ? T.confirm_files_folder : T.confirm_files_one, entry.name, filesUndo()), readFolder);
  }
});
$("files-send").addEventListener("change", async () => {
  const input = $("files-send"), sending = [...input.files], visit = robotFiles.visit, say = filesSay();
  const large = sending.find((file) => file.size > FILES_SEND_MAX);
  if (large) { say(fmt(T.files_too_large, large.name), "bad"); input.value = ""; return; }
  const over = sending.filter((file) => robotFiles.entries.some((x) => x.name === file.name)).map((file) => file.name);
  if (over.length && !(await ask({ text: fmt(T.confirm_files_over, over.join(", ")), ok: T.files_over }))) { input.value = ""; return; }
  input.disabled = true;
  const to = { name: robotFiles.server, ...filesWho() }, below = filesPath();
  let bad = "";
  for (const file of sending) {
    say(fmt(T.files_sending, file.name), "muted");
    const query = new URLSearchParams({ ...to, path: [below, file.name].filter(Boolean).join("/") });
    try {
      const r = await fetch(`/api/files/put?${query}`, { method: "POST", cache: "no-store", headers: { "content-type": "application/octet-stream" }, body: file });
      const said = await r.json().catch(() => ({}));
      if (!r.ok || !said.ok) bad = `${file.name}: ${refusal(said, r.status)}`;
    } catch (_) { bad = fmt(T.outputs_cut, file.name); }
    if (bad) break;
  }
  if (visit !== robotFiles.visit) return;
  await readFolder();
  note("files-msg", bad || fmt(T.files_sent, sending.length), bad ? "bad" : "ok");
});
