// A repeat's request and environment, changed in place.
import { editOutcome, environmentDelta, readSize, requestDelta, rowMode, SHOWN_FIELDS, shownValue } from "/ui/repeat-env.js";
import { $, ask, esc, fmt, LANG, openDialog, span, store } from "/ui/core.js";
import { call, note, shownName, state, T } from "/page/state.js";
import { refresh } from "/page/fleet.js";
import { GIB } from "/page/admin.js";

export let repeatEditor = null;
function lockRepeatEditor(e) {
  if (repeatEditor !== e) return;
  const locked = e.busy || !!e.pending || !e.binding;
  for (const row of $("repeat-env-rows").children) {
    if (row.was) { for (const el of row.querySelectorAll("button, textarea, input")) el.disabled = locked || (row.removed && el.tagName !== "BUTTON"); continue; }
    const action = row.querySelector("select");
    action.disabled = locked;
    row.querySelector("[data-json]").disabled = locked;
    row.querySelector("textarea").disabled = locked || action.value !== "set";
  }
  $("repeat-env-add").disabled = locked;
  $("repeat-env-name").disabled = locked;
  $("repeat-env-save").disabled = locked;
  for (const el of $("repeat-req").querySelectorAll("input, select")) el.disabled = locked;
  for (const el of document.querySelectorAll("[name=repeat-apply]")) el.disabled = locked;
  for (const what of ["command", "callback"]) $(`repeat-req-${what}`).disabled = locked || $(`repeat-req-${what}-mode`).value !== "set";
}
function repeatRows() {
  return [...$("repeat-env-rows").children].map(row => {
    const text = row.querySelector("textarea").value, json = row.querySelector("[data-json]").checked;
    const mode = row.was ? rowMode({ text, json, was: row.was, removed: row.removed, fresh: row.fresh }) : row.querySelector("select").value;
    return { name: row.dataset.name, mode, text, json };
  });
}
// A variable with its value (0.3.11): change the text, or remove it.
function addValueRow(name, value, fresh = false) {
  const row = document.createElement("div");
  row.className = "env-row"; row.dataset.name = name;
  row.innerHTML = `<code>${esc(name)}</code><textarea rows="1" class="mono" spellcheck="false" autocomplete="off" aria-label="${esc(name)}"></textarea>
    <label class="small" title="${esc(T.repeat_env_json_title)}"><input type="checkbox" data-json> JSON</label><button type="button" class="small" data-env-drop></button>`;
  const text = row.querySelector("textarea"), json = row.querySelector("[data-json]"), drop = row.querySelector("[data-env-drop]");
  const shown = shownValue(value);
  text.value = shown.text; json.checked = shown.json;
  // As the field gives it back, so an untouched one is never a change.
  row.was = { text: text.value, json: json.checked }; row.fresh = fresh; row.removed = false;
  const paint = () => {
    const mode = rowMode({ text: text.value, json: json.checked, was: row.was, removed: row.removed, fresh });
    row.classList.toggle("changed", mode === "set"); row.classList.toggle("removed", mode === "remove");
    drop.textContent = row.removed ? T.repeat_env_undo : T.repeat_env_remove;
    drop.classList.toggle("danger", !row.removed);
    text.disabled = json.disabled = row.removed;
    text.rows = Math.min(8, Math.max(1, text.value.split("\n").length, Math.ceil(text.value.length / 90)));
  };
  text.addEventListener("input", paint); json.addEventListener("change", paint);
  drop.addEventListener("click", () => { if (fresh) { row.remove(); return; } row.removed = !row.removed; paint(); });
  paint();
  $("repeat-env-rows").append(row);
  if (fresh) text.focus();
}
function addRepeatRow(name, fresh = false) {
  const row = document.createElement("div");
  row.className = "card"; row.dataset.name = name;
  row.innerHTML = `<div class="row"><code>${esc(name)}</code><select aria-label="${esc(T.repeat_env_action)}">
    <option value="keep">${esc(T.repeat_env_keep)}</option><option value="set">${esc(T.repeat_env_set)}</option><option value="remove">${esc(T.repeat_env_remove)}</option></select>
    <label class="small"><input type="checkbox" data-json> ${esc(T.repeat_env_json)}</label></div>
    <textarea rows="2" spellcheck="false" autocomplete="off" aria-label="${esc(T.repeat_env_value)}" disabled></textarea>`;
  const action = row.querySelector("select"), value = row.querySelector("textarea");
  action.value = fresh ? "set" : "keep"; value.disabled = !fresh;
  action.addEventListener("change", () => { value.disabled = action.value !== "set"; });
  $("repeat-env-rows").append(row);
}
// A value in the confirmation: one line, cut when it is long.
const brief = (v) => { const one = JSON.stringify(v).slice(1, -1); return v === "" ? `(${T.repeat_env_empty})` : one.length > 80 ? one.slice(0, 77) + "…" : one; };
// 0.3.8: the rest of the request, shown as the server describes it (never
// its command or callback), from a server that does; an older one edits
// the environment only.
const reqModes = () => [["keep", T.repeat_env_keep], ["set", T.repeat_env_set], ["remove", T.repeat_env_remove]]
  .map(([v, t]) => new Option(t, v));
for (const what of ["command", "callback"]) {
  $(`repeat-req-${what}-mode`).replaceChildren(...reqModes());
  $(`repeat-req-${what}-mode`).setAttribute("aria-label", T[`repeat_req_${what}`]);
  $(`repeat-req-${what}`).setAttribute("aria-label", T.repeat_env_value);
  $(`repeat-req-${what}-mode`).addEventListener("change", () => { $(`repeat-req-${what}`).disabled = $(`repeat-req-${what}-mode`).value !== "set"; });
}
// 0.4.13: under a field, what was understood of it, before it is saved.
export const sizeSaid = (n) => fmt(T.size_is, `${(n >= GIB ? n / GIB : n / 1024 ** 2).toLocaleString(LANG === "pt" ? "pt-BR" : "en-US", { maximumFractionDigits: 2, useGrouping: false })} ${n >= GIB ? "GiB" : "MiB"}`);
function sayField(field, text, bad) {
  const at = $(`repeat-req-${field}-is`);
  at.textContent = text;
  at.classList.toggle("bad", !!bad);
}
function requestSaid() {
  for (const field of ["memory", "shm"]) {
    const text = $(`repeat-req-${field}`).value.trim(), size = readSize(text);
    // What the server already holds is shown as it is, whatever it is.
    const kept = text === String(repeatEditor?.request?.[field] ?? "");
    sayField(field, size ? sizeSaid(size.bytes) : text && !kept ? T.size_bad : "", !size && !kept);
  }
  const secs = $("repeat-req-timeout_secs").value.trim();
  sayField("timeout_secs", /^[1-9]\d*$/.test(secs) ? fmt(T.size_is, span(Number(secs))) : "");
}
for (const [field, text] of [["memory", "size_example"], ["shm", "size_example_shm"], ["cpu", "cpu_example"], ["timeout_secs", "secs_example"]]) {
  $(`repeat-req-${field}`).placeholder = T[text];
}
for (const field of ["memory", "shm", "timeout_secs"]) $(`repeat-req-${field}`).addEventListener("input", requestSaid);
function fillRequest(e, request) {
  e.request = request || null;
  $("repeat-req").hidden = $("repeat-apply").hidden = !request;
  if (!request) return;
  for (const field of SHOWN_FIELDS) $(`repeat-req-${field}`).value = request[field] == null ? "" : String(request[field]);
  $("repeat-req-files-row").hidden = request.files === undefined;
  $("repeat-req-files").checked = request.files === true;
  for (const what of ["command", "callback"]) { $(`repeat-req-${what}-mode`).value = "keep"; $(`repeat-req-${what}`).value = ""; }
  $("repeat-req-command-now").textContent = request.command_args ? fmt(T.repeat_req_args, request.command_args) : T.repeat_req_none;
  $("repeat-req-callback-now").textContent = request.callback ? T.repeat_req_set : T.repeat_req_none;
  document.querySelector("[name=repeat-apply][value=next]").checked = true;
  requestSaid();
}
function requestForm() {
  const form = { command_mode: $("repeat-req-command-mode").value, command: $("repeat-req-command").value,
    callback_mode: $("repeat-req-callback-mode").value, callback: $("repeat-req-callback").value, files: $("repeat-req-files").checked };
  for (const field of SHOWN_FIELDS) form[field] = $(`repeat-req-${field}`).value;
  return form;
}
const RUN_TEXT = { next: "repeat_env_saved", restarted: "repeat_run_restarted", started: "repeat_run_started",
  paused: "repeat_run_paused", not_stopped: "repeat_run_not_stopped", unchanged: "repeat_env_saved" };
function fillRepeatEditor(e, data) {
  e.revision = data.environment.revision; e.binding = data.binding; e.pending = null;
  fillRequest(e, data.environment.request);
  $("repeat-env-target").textContent = `${e.name} · ${data.server_url || ""} · ${e.id} · ${T.repeat_env_revision} ${e.revision}`;
  $("repeat-env-rows").replaceChildren();
  // A server before 0.3.11 gives the names only: Keep, Replace or Remove.
  e.values = data.environment.env || null;
  for (const name of [...data.environment.names].sort()) e.values ? addValueRow(name, e.values[name] ?? "") : addRepeatRow(name);
  $("repeat-env-help").textContent = e.values ? T.repeat_edit_help : T.repeat_edit_help_old;
  $("repeat-env-check").hidden = true;
  $("repeat-env-save").disabled = false;
}
async function loadRepeatEditor(e) {
  lockRepeatEditor(e);
  $("repeat-env-save").disabled = true;
  const r = await call("/api/repeats/environment", {name:e.name,id:e.id});
  if (repeatEditor !== e) return;
  if (!r.ok) { note("repeat-env-note", r.data.error, "bad"); return; }
  if (e.binding && e.binding !== r.data.binding) { note("repeat-env-note", T.repeat_env_target_changed, "bad"); return; }
  fillRepeatEditor(e,r.data); lockRepeatEditor(e);
  note("repeat-env-note","","muted");
}
export async function openRepeatEnvironment(name,id) {
  const e = {name,id,binding:null,pending:null,busy:false}; repeatEditor = e;
  // Its other half, on a server that has it.
  $("env-tabs").hidden = !state.servers.find((s) => s.name === name)?.repeats?.repeats?.find((r) => r.id === id)?.stats;
  $("repeat-env-rows").replaceChildren(); $("repeat-env-name").value = "";
  $("repeat-env-target").textContent = `${shownName(name)} · ${id}`;
  $("repeat-env-note").textContent = $("repeat-env-help").textContent = "";
  $("repeat-req").hidden = $("repeat-apply").hidden = true;
  $("repeat-env-check").hidden = true;
  openDialog($("repeat-env-dialog"));
  await loadRepeatEditor(e);
}
async function checkRepeatEdit(e) {
  const r = await call("/api/repeats/environment", {name:e.name,id:e.id});
  if (repeatEditor !== e) return;
  if (!r.ok) { note("repeat-env-note", `${T.repeat_env_unknown} ${r.data.error || ""}`, "warn"); return; }
  if (r.data.binding !== e.binding) { note("repeat-env-note",T.repeat_env_target_changed,"bad"); return; }
  const outcome = editOutcome(r.data.environment,e.pending);
  if (outcome === "confirmed") {
    fillRepeatEditor(e,r.data);
    note("repeat-env-note",fmt(e.request ? T.repeat_saved_unknown_run : T.repeat_env_saved,e.revision),"ok");
    refresh();
  } else note("repeat-env-note",outcome === "conflict" ? T.repeat_env_conflict : T.repeat_env_unknown,"warn");
}
$("repeat-env-add").addEventListener("click",()=>{
  if (!repeatEditor || repeatEditor.busy || repeatEditor.pending) return;
  const name = $("repeat-env-name").value.trim();
  if (!/^[A-Za-z_][A-Za-z0-9_]{0,255}$/.test(name) || repeatRows().some(r=>r.name===name)) { note("repeat-env-note",T.repeat_env_invalid,"bad"); return; }
  if (repeatEditor.values) addValueRow(name,"",true); else addRepeatRow(name,true);
  $("repeat-env-name").value="";
});
$("repeat-env-save").addEventListener("click",async()=>{
  const e=repeatEditor;
  if (!e || e.busy || e.pending || !e.binding) return;
  let delta, request = {};
  const size = e.request && ["memory", "shm"].find((field) => $(`repeat-req-${field}-is`).classList.contains("bad"));
  if (size) { note("repeat-env-note", T.size_bad, "bad"); $(`repeat-req-${size}`).focus(); return; }
  try {
    if (e.request) request = requestDelta(e.request, requestForm());
    delta = environmentDelta(repeatRows(), Object.keys(request).length > 0);
  } catch (error) { note("repeat-env-note", `${T.repeat_env_invalid} ${error.message}`, "bad"); return; }
  const apply = e.request ? document.querySelector("[name=repeat-apply]:checked").value : null;
  // What changes, by name; the shown fields with their values, the command
  // and the callback by operation only, as the environment.
  const said = (field, v) => v === null ? `${T.repeat_env_remove}: ${field}`
    : ["command", "callback_url"].includes(field) ? `${T.repeat_env_set}: ${field}` : `${field}: ${e.request[field] ?? "–"} → ${v}`;
  const details=[`${shownName(e.name)} · ${e.id} · ${T.repeat_env_revision} ${e.revision}`,
    ...Object.entries(request).map(([field, v]) => said(field, v)),
    ...Object.entries(delta.set).map(([n,v])=>e.values ? `${n}: ${n in e.values ? brief(e.values[n]) + " → " : "+ "}${brief(v)}`
      : `${T.repeat_env_set}: ${n}${v === "" ? ` (${T.repeat_env_empty})` : ""}`),
    ...delta.remove.map(n=>`${T.repeat_env_remove}: ${n}`),
    ...(apply ? ["", apply === "now" ? T.repeat_apply_now : T.repeat_apply_next] : [])].join("\n");
  const body = { ...(Object.keys(delta.set).length ? { set: delta.set } : {}), ...(delta.remove.length ? { remove: delta.remove } : {}),
    ...(Object.keys(request).length ? { request } : {}), ...(apply ? { apply } : {}) };
  e.busy=true; lockRepeatEditor(e);
  try {
    if (!(await ask({text:apply === "now" ? T.repeat_confirm_now : e.request ? T.repeat_confirm : T.repeat_env_confirm,details,ok:T.save,danger:apply === "now"}))) return;
    if (repeatEditor !== e) return;
    const pending={revision:e.revision,edit_id:crypto.randomUUID()};
    e.pending=pending; $("repeat-env-save").disabled=true;
    $("repeat-env-check").hidden=false;
    const r=await call("/api/repeats/environment/save",{name:e.name,id:e.id,binding:e.binding,patch:{...pending,...body}});
    if (repeatEditor !== e) return;
    if (r.ok && r.data.binding === e.binding && editOutcome(r.data.environment,pending) === "confirmed") {
      const run = r.data.environment.run || "next";
      const shown = !!e.values;
      fillRepeatEditor(e,r.data);
      // The reply to an edit names the variables only: their values again.
      if (shown) {
        const again = await call("/api/repeats/environment",{name:e.name,id:e.id});
        if (repeatEditor !== e) return;
        if (again.ok && again.data.binding === e.binding) fillRepeatEditor(e,again.data);
      }
      note("repeat-env-note",fmt(T[RUN_TEXT[run] || "repeat_env_saved"],e.revision),run === "not_stopped" ? "warn" : "ok"); refresh();
    } else if ([400,413,422].includes(r.status) && r.data.outcome === "refused") {
      e.pending=null; $("repeat-env-save").disabled=false; $("repeat-env-check").hidden=true;
      note("repeat-env-note",r.data.error,"bad");
    } else await checkRepeatEdit(e); // Only a read follows an uncertain write.
  } finally { e.busy=false; lockRepeatEditor(e); }
});
$("repeat-env-check").addEventListener("click",async()=>{
  const e=repeatEditor; if (!e || e.busy || !e.pending) return;
  e.busy=true; try { await checkRepeatEdit(e); } finally { e.busy=false; lockRepeatEditor(e); }
});
$("repeat-env-reload").addEventListener("click",async()=>{
  const e=repeatEditor; if (!e || e.busy) return;
  e.busy=true; lockRepeatEditor(e);
  try { if (await ask({text:T.repeat_env_reload_confirm,ok:T.repeat_env_reload,danger:true})) await loadRepeatEditor(e); }
  finally { e.busy=false; lockRepeatEditor(e); }
});
$("repeat-env-close").addEventListener("click",()=>$("repeat-env-dialog").close());
$("repeat-env-dialog").addEventListener("close",()=>{
  repeatEditor=null; $("repeat-env-rows").replaceChildren(); $("repeat-env-name").value="";
});

// Disclosures follow the operator’s explicit preference.
for (const el of document.querySelectorAll("details[id]:not(#ended-card, #push-card, #observe-card, #more-menu, #attention-more)")) {
  const key = "monitor.open." + el.id;
  const saved = store.get(key);
  if (saved !== null && saved !== undefined) el.open = saved === "1";
  el.addEventListener("toggle", () => store.set(key, el.open ? "1" : "0"));
}
