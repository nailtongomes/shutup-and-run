// The snapshot: this monitor whole, kept, shared, recovered and restored.
import { $, ask, esc, fmt, LANG, openDialog, request, store, when } from "/ui/core.js";
import { call, download, flash, selected, setSelected, T } from "/page/state.js";
import { runNow } from "/page/push.js";
import { paintNotify } from "/page/notices.js";
import { refresh } from "/page/fleet.js";
import { endedPrefs, PERIODS } from "/page/ended.js";

// ---- the snapshot: this monitor whole, to restore on another PC

const PAGE_KEYS = ["monitor.lang", "monitor.theme", "monitor.selected", "monitor.view", "monitor.ended.failed", "monitor.ended.limit", "monitor.ended.period", "monitor.ended.short", "monitor.notify"];
function pagePrefs() {
  const out = {};
  for (const key of PAGE_KEYS) { const v = store.get(key); if (v != null) out[key] = v; }
  return out;
}
const snapError = (text) => { $("snap-error").textContent = text; $("snap-error").hidden = !text; };
// The same dialog shares one server: always sealed, nothing else in it.
let sharing = null;
export function openSnap(server) {
  sharing = server;
  $("snap-form").reset(); snapError("");
  $("snap-form").querySelector("h2").textContent = server ? fmt(T.share_title, server) : T.snap_title;
  $("snap-form").querySelector("p").textContent = server ? T.share_intro : T.snap_intro;
  openDialog($("snap-dialog"));
}
$("export").addEventListener("click", () => openSnap(null));
$("snap-cancel").addEventListener("click", () => { $("snap-form").reset(); $("snap-dialog").close(); });
$("snap-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const f = event.target;
  const password = f.elements.password.value;
  if (password !== f.elements.again.value) { snapError(T.snap_mismatch); return; }
  if (!password && sharing) { snapError(T.share_needs_password); return; }
  if (!password && !(await ask({ text: T.snap_clear_warn, ok: T.do_save_plain }))) return;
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

// What a mistake took from this monitor, back from its own copies: the
// same preview and the same restore as a snapshot's, joining by default.
$("recover-close").addEventListener("click", () => $("recover-dialog").close());
$("recover").addEventListener("click", async () => {
  const r = await request("/api/copies");
  if (!r.ok) { flash(r.data.error || `HTTP ${r.status}`, "bad"); return; }
  $("recover-intro").textContent = fmt(T.recover_intro, r.data.days);
  const kinds = { servers: T.restore_servers, values: T.restore_values, templates: T.restore_templates, relays: T.restore_relays };
  const names = (list, sign, cls) => list.map((x) => `<span class="${cls}">${sign} ${esc(x.name)} <span class="muted">(${esc(kinds[x.kind].toLowerCase())})</span></span>`);
  const rows = r.data.copies.map((c) => {
    const parts = c.damaged ? [`<span class="bad">${esc(T.recover_damaged)}</span>`] : [...names(c.gone, "+", "ok"), ...names(c.changed, "~", "warn")];
    const shown = parts.slice(0, 8).join("<br>") + (parts.length > 8 ? `<br>… +${parts.length - 8}` : "");
    return `<li data-copy><div><strong>${esc(when(c.at))}</strong> <span class="small muted">${esc(c.daily ? T.recover_daily : T.recover_change)}</span>
      <div class="small">${shown || `<span class="muted">${esc(T.recover_same)}</span>`}</div></div>
      <div class="work-actions">${parts.length && !c.damaged ? `<button type="button" data-recover="${esc(c.id)}">${esc(T.recover_look)}</button>` : ""}</div></li>`;
  });
  $("recover-list").innerHTML = rows.length ? `<ul class="work-list">${rows.join("")}</ul>` : `<p class="muted">${esc(T.recover_none)}</p>`;
  openDialog($("recover-dialog"));
});
export function recoverFrom(copy) {
  $("recover-dialog").close();
  $("restore-title").textContent = T.recover;
  restoring = { copy, name: when(Number(copy.split("-")[0])), plan: null };
  restoreForm().reset();
  restoreForm().elements.mode.value = "merge";
  $("restore-file").textContent = restoring.name;
  $("restore-pw").hidden = true;
  $("restore-plan").innerHTML = "";
  openDialog($("restore-dialog"));
  restorePreview();
}

// A restore is looked at first (preview), then done: all of it or none.
let restoring = null;
const restoreForm = () => $("restore-form");
function restoreBody(preview) {
  const f = restoreForm();
  const from = restoring.copy ? { copy: restoring.copy } : { file: restoring.file };
  return { ...from, password: f.elements.password.value, replace: f.elements.mode.value === "mirror", preview };
}
$("import").addEventListener("change", async (event) => {
  const file = event.target.files[0];
  event.target.value = "";
  if (!file) return;
  let parsed;
  try { parsed = JSON.parse(await file.text()); } catch (e) { flash(fmt(T.bad_file, e.message), "bad"); return; }
  $("restore-title").textContent = T.restore_title;
  restoring = { file: parsed, name: file.name, plan: null };
  restoreForm().reset();
  // A server shared by its owner joins what this monitor has.
  restoreForm().elements.mode.value = parsed && parsed.share ? "merge" : "mirror";
  $("restore-file").textContent = file.name;
  $("restore-pw").hidden = !(parsed && parsed.sealed);
  $("restore-plan").innerHTML = "";
  openDialog($("restore-dialog"));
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
  const meta = restoring.copy ? T.recover_meta : d.saved_at ? fmt(T.restore_meta, when(Date.parse(d.saved_at) / 1000), d.version || "?", d.sealed ? T.restore_sealed : T.restore_plain) : T.restore_old;
  const list = (label, x, same = []) => {
    const parts = [...x.add.map((n) => `<span class="ok">+ ${esc(n)}</span>`), ...x.replace.filter((n) => !same.includes(n)).map((n) => `<span class="warn">~ ${esc(n)}</span>`), ...x.remove.map((n) => `<span class="bad">− ${esc(n)}</span>`)];
    return `<dt>${esc(label)}</dt><dd class="mono">${parts.join(" ") || esc(T.restore_nothing)}</dd>`;
  };
  const page = Object.keys(d.page || {}).map((k) => k.replace("monitor.", ""));
  const m = d.micro_apps;
  const notes = [
    m?.left_out ? `<p class="flash warn">${esc(T.restore_apps_out)}</p>` : "",
    m?.host_refused ? `<p class="flash warn">${esc(T.restore_apps_host)}</p>` : "",
    (m?.keys_missing || []).length ? `<p class="flash warn">${esc(fmt(T.restore_apps_keys, m.keys_missing.join(", ")))}</p>` : "",
    d.newer ? `<p class="flash warn">${esc(fmt(T.restore_newer, d.version))}</p>` : "",
    (d.moved || []).length ? `<p class="flash warn">${esc(fmt(T.restore_moved, d.moved.join(", ")))}</p>` : "",
    (d.links_paused || []).length ? `<p class="flash warn">${esc(fmt(T.restore_links_paused, d.links_paused.join(", ")))}</p>` : "",
  ].join("");
  $("restore-plan").innerHTML = `<p class="muted small">${esc(meta)}</p>${notes}
    <dl class="kv">${list(T.restore_servers, c.servers, c.same?.servers)}${list(T.restore_values, c.values, c.same?.values)}${list(T.restore_templates, c.templates, c.same?.templates)}${c.relays ? list(T.restore_relays, c.relays, c.same?.relays) : ""}${m?.apps ? list(T.restore_apps, m.apps) + list(T.restore_accounts, m.accounts) : ""}</dl>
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
  const apps = restoring.plan.micro_apps;
  const removed = [...c.servers.remove, ...c.values.remove, ...c.templates.remove, ...((c.relays && c.relays.remove) || [])];
  const lost = [...(apps?.apps?.remove || []).map((name) => `/${name}`), ...(apps?.accounts?.remove || [])];
  if (lost.length && !(await ask({ text: fmt(T.restore_confirm_apps, lost.join(", ")), ok: T.do_restore, danger: true }))) return;
  if (removed.length && !(await ask({ text: fmt(T.restore_confirm_remove, removed.join(", ")), ok: T.do_restore, danger: true, typed: T.do_restore }))) return;
  const paused = restoring.plan.links_paused || [];
  if (paused.length && !(await ask({ text: fmt(T.restore_confirm_links, paused.join(", ")), ok: T.do_restore, danger: true }))) return;
  const r = await call("/api/import", restoreBody(false));
  if (!r.ok) { $("restore-plan").innerHTML = `<p class="bad">${esc(fmt(T.restore_failed, r.data.error))}</p>`; return; }
  const name = restoring.name;
  restoring = null;
  restoreForm().reset();
  $("restore-dialog").close();
  const page = r.data.page || {};
  for (const [key, value] of Object.entries(page)) store.set(key, value);
  const themeNow = document.documentElement.dataset.theme;
  if ((page["monitor.lang"] && page["monitor.lang"] !== LANG) || (page["monitor.theme"] && page["monitor.theme"] !== themeNow)) { location.reload(); return; }
  const done = r.data.changes;
  const n = (x) => x.add.length + x.replace.filter((name) => !Object.entries(done).some(([kind, list]) => list === x && done.same?.[kind]?.includes(name))).length;
  setSelected(store.get("monitor.selected") || selected);
  endedPrefs.failed = store.get("monitor.ended.failed") === "1";
  endedPrefs.limit = [20, 100, 500].includes(Number(store.get("monitor.ended.limit"))) ? Number(store.get("monitor.ended.limit")) : 20;
  $("ended-failed").checked = endedPrefs.failed;
  endedPrefs.short = $("ended-short").checked = store.get("monitor.ended.short") === "1";
  $("ended-limit").value = String(endedPrefs.limit);
  endedPrefs.period = PERIODS.includes(store.get("monitor.ended.period")) ? store.get("monitor.ended.period") : "all";
  $("ended-period").value = endedPrefs.period;
  paintNotify();
  flash(fmt(T.restore_done, name, n(done.servers), n(done.values), n(done.templates)), "ok");
  refresh();
});
