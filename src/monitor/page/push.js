// The push form: its draft, a schedule, templates, values, and the request
// as curl or n8n.
import { $, ask, esc, fmt, LANG, span, when } from "/ui/core.js";
import { call, flash, note, selected, selectionEpoch, shownName, state, T } from "/page/state.js";
import { moveTo, refresh } from "/page/fleet.js";
import { extra } from "/page/ended.js";

// The push form through a reload or a sign-in (0.4.8), in this tab only:
// never a value whose name or text looks like a secret, or a callback.
const DRAFT = "monitor.draft";
const SECRETISH = /pass|senha|secret|segredo|token|key|chave|cred|auth|cookie|pwd|\bpin\b|cert|private|session|login|user|cpf|cnpj|bearer|:\/\/[^/\s]*@/i;
function keepDraft() {
  let kept = null;
  const request = pushRequest();
  if (selected && request && typeof request === "object" && Object.keys(request).length) {
    const left = [];
    if (request.env && typeof request.env === "object") {
      for (const [name, value] of Object.entries(request.env)) {
        const text = typeof value === "string" ? value : JSON.stringify(value);
        if (/^\{\{kv\.[^}]+\}\}$/.test(text) || !text || !(SECRETISH.test(name) || SECRETISH.test(text))) continue;
        request.env[name] = "";
        left.push(name);
      }
    }
    for (const what of ["callback_url", "command"]) {
      if (request[what] == null || (what === "command" && !SECRETISH.test(JSON.stringify(request[what])))) continue;
      delete request[what];
      left.push(what);
    }
    kept = JSON.stringify({ server: selected, request, count: $("push-count").value, left });
  }
  try { if (kept) sessionStorage.setItem(DRAFT, kept); else sessionStorage.removeItem(DRAFT); } catch { /* not kept */ }
}
addEventListener("pagehide", keepDraft);
let draftRead = false;
export function restoreDraft() {
  if (draftRead || !selected) return;
  draftRead = true;
  let draft = null;
  try { draft = JSON.parse(sessionStorage.getItem(DRAFT)); sessionStorage.removeItem(DRAFT); } catch { /* none */ }
  if (!draft?.request || draft.server !== selected) return;
  setRequest(draft.request);
  $("push-count").value = draft.count || "1";
  $("push-card").open = true;
  note("tpl-note", draft.left?.length ? fmt(T.draft_left, draft.left.join(", ")) : T.draft_back, draft.left?.length ? "warn" : "muted");
}

export function openPush() {
  const card = $("push-card");
  if (!selected || card.hidden) return;
  card.open = true;
  moveTo(card.querySelector("summary"));
}

// ---- reuse: a job's request back in the push form

function findJob(s, id, repeat) {
  const all = [...((s.jobs && s.jobs.jobs) || []), ...((s.ended && s.ended.jobs) || []), ...((extra[s.name] && extra[s.name].jobs) || [])];
  const job = all.find((j) => j.id === id) || {};
  const r = ((s.repeats && s.repeats.repeats) || []).find((x) => x.id === repeat) || {};
  return { job, r };
}
export async function reuse(id, repeat) {
  const s = state.servers.find((x) => x.name === selected);
  if (!s) return;
  const epoch = selectionEpoch;
  const r = await call("/api/reuse", { name: s.name, ids: [id, repeat].filter(Boolean) });
  if (epoch !== selectionEpoch) return;
  let request, count = 1, text, cls = "ok";
  if (r.ok && r.data.found) {
    request = r.data.request;
    count = r.data.count || 1;
    text = fmt(T.reused, span(state.now - r.data.at));
  } else {
    // Pushed by someone else: what the server's lists show, nothing more.
    const { job, r: rep } = findJob(s, id, repeat);
    request = { image: job.image ?? rep.image ?? "" };
    const key = job.concurrency_key ?? rep.concurrency_key;
    if (key != null) request.concurrency_key = key;
    if (rep.repeat) request.repeat = rep.repeat;
    request.env = {};
    text = fmt(T.reused_partial, Object.keys(request).filter((k) => k !== "env").join(", "));
    cls = "warn";
  }
  $("push-request").value = JSON.stringify(request, null, 2);
  const currentRepeat = ((s.repeats && s.repeats.repeats) || []).find((r) => r.id === repeat);
  if (currentRepeat?.revision > 0) { text += " " + T.reuse_edited; cls = "warn"; }
  $("push-count").value = count;
  $("required-env").value = JSON.stringify(r.ok && r.data.found ? r.data.required_env || {} : {}, null, 2);
  repeatButton();
  note("tpl-note", text, cls);
  openPush();
}

// A repeat stopped from here, back in the push form: the person reads it
// and pushes. Nothing starts by this click.
export async function makeAgain(server, id) {
  const epoch = selectionEpoch;
  const r = await call("/api/repeats/stopped", { name: server, id });
  if (epoch !== selectionEpoch) return;
  if (!r.ok) { flash(r.data.error || `HTTP ${r.status}`, "bad"); return; }
  const d = r.data;
  $("push-count").value = d.count || 1;
  $("required-env").value = JSON.stringify(d.required_env || {}, null, 2);
  setRequest(d.request);
  const text = [fmt(d.whole ? T.again_loaded : T.again_partial, d.name), d.edited ? T.reuse_edited : "", d.count > 1 ? fmt(T.again_count, d.count) : ""].filter(Boolean).join(" ");
  note("tpl-note", text, d.whole && !d.edited ? "ok" : "warn");
  openPush();
}
export function stoppedRepeats(s) {
  const list = s.stopped_repeats || [];
  if (!list.length) return "";
  return `<details id="stopped-repeats"><summary>${esc(fmt(T.stopped_title, list.length))}</summary>
    <p class="small muted">${esc(T.stopped_intro)}</p><ul class="work-list">${list.map((r) => `<li><div><strong>${esc(r.name)}</strong>
      <div class="small muted">${esc(fmt(T.stopped_at, when(r.at)))}${r.whole ? "" : " · " + esc(T.stopped_partial)}</div></div>
      <div class="work-actions"><button type="button" data-again="${esc(r.id)}">${esc(T.stopped_again)}</button></div></li>`).join("")}</ul></details>`;
}

// The push form's + Repeat: adds or takes away `repeat` in the request.
const REPEAT_EXAMPLE = { after_secs: 300, night_hours: "23-04", night_after_secs: 1800, yield: false };
function pushRequest() { try { return JSON.parse($("push-request").value); } catch (_) { return null; } }
const scheduled = (r) => !!(r && r.repeat && typeof r.repeat.cron === "string");
export function repeatButton() {
  const r = pushRequest();
  $("push-repeat").textContent = r && r.repeat && !scheduled(r) ? T.push_repeat_off : T.push_repeat;
  $("push-cron").textContent = scheduled(r) ? T.push_cron_off : T.push_cron;
  if (scheduled(r)) $("cron-box").hidden = false;
  const on = (state?.servers || []).find((s) => s.name === selected)?.health?.robot_files;
  $("push-files").hidden = !on && r?.files !== true;
  $("push-files").textContent = r?.files === true ? T.push_files_off : T.push_files;
  cronPreview();
}
function setRequest(r) {
  $("push-request").value = JSON.stringify(r, null, 2);
  repeatButton();
}
$("push-repeat").addEventListener("click", () => {
  const r = pushRequest();
  if (!r || typeof r !== "object") return;
  if (r.repeat && !scheduled(r)) delete r.repeat; else r.repeat = { ...REPEAT_EXAMPLE };
  $("cron-box").hidden = true;
  setRequest(r);
  note("tpl-note", r.repeat ? T.push_repeat_note : "", "muted");
});
$("push-files").addEventListener("click", () => {
  const r = pushRequest();
  if (!r || typeof r !== "object") return;
  // Its folder has the robot's name, which the request must carry.
  if (r.files === true) delete r.files;
  else { r.files = true; r.env = { ...r.env, COMPUTERNAME: r.env?.COMPUTERNAME ?? "" }; }
  setRequest(r);
  note("tpl-note", r.files ? T.push_files_note : "", "muted");
});
$("push-request").addEventListener("input", repeatButton);

// The push form's + Schedule (0.3.1): `repeat.cron`, from a shortcut or
// written by hand, with its next starts read by the server's own parser.
const CRON_PRESETS = [
  ["nightly", "0 23 * * *"], ["weeknights", "0 22 * * 1-5"], ["weekend", "0 2 * * 6,0"],
  ["mwf", "0 20 * * 1,3,5"], ["workdays", "0 8 * * 1-5"], ["night15", "*/15 22-23,0-5 * * *"],
  ["hourly", "0 * * * *"], ["quarter", "*/15 * * * *"], ["monthly", "0 3 1 * *"],
];
$("cron-presets").innerHTML = CRON_PRESETS.map(([k, expr]) =>
  `<button type="button" class="small" data-cron="${esc(expr)}" title="${esc(expr)}">${esc(T.cron_presets[k] || k)}</button>`).join("");
$("cron-presets").addEventListener("click", (e) => {
  const b = e.target.closest("[data-cron]");
  const r = pushRequest();
  if (!b || !r || typeof r !== "object") return;
  r.repeat = { cron: b.dataset.cron };
  setRequest(r);
});
$("push-cron").addEventListener("click", () => {
  const r = pushRequest();
  if (scheduled(r)) {
    delete r.repeat;
    $("cron-box").hidden = true;
    setRequest(r);
    return;
  }
  $("cron-box").hidden = !$("cron-box").hidden;
  cronPreview();
});
export const CRON_DAY = new Intl.DateTimeFormat(LANG === "pt" ? "pt-BR" : "en", { weekday: "short", day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit", timeZone: "UTC" });
let cronAsked = "";
async function cronPreview() {
  const r = pushRequest();
  const out = $("cron-preview");
  if (!scheduled(r)) { cronAsked = ""; out.textContent = ""; return; }
  const expr = r.repeat.cron;
  const asked = `${selected}\n${expr}`;
  if (asked === cronAsked) return;
  cronAsked = asked;
  const a = await call("/api/cron", { cron: expr, name: selected || null });
  if (cronAsked !== asked) return;
  if (!a.ok) { out.className = "small bad"; out.textContent = a.data.error || ""; return; }
  out.className = "small";
  const times = a.data.next.map((n) => CRON_DAY.format(new Date((n.at + n.offset_secs) * 1000)));
  out.textContent = `${fmt(T.cron_next, times.join(" · "))} (${a.data.server_clock ? T.cron_server_clock : T.cron_local_clock})`;
}
let templateNames = "";
export function requiredEnv() { return JSON.parse($("required-env").value || "{}"); }
export function renderTemplates() {
  const names = JSON.stringify((state.templates || []).map((t) => t.name));
  if (names === templateNames) return;
  templateNames = names;
  const list = $("tpl-list");
  const keep = list.value;
  list.innerHTML = `<option value="">${esc(T.tpl_pick)}</option>` + (state.templates || []).map((t) => `<option>${esc(t.name)}</option>`).join("");
  list.value = (state.templates || []).some((t) => t.name === keep) ? keep : "";
}

$("tpl-load").addEventListener("click", () => {
  const t = (state.templates || []).find((x) => x.name === $("tpl-list").value);
  if (!t) return;
  $("push-request").value = JSON.stringify(t.request, null, 2);
  $("required-env").value = JSON.stringify(t.required_env || {}, null, 2);
  $("push-count").value = t.count || 1;
  repeatButton();
  note("tpl-note", t.server && t.server !== selected ? fmt(T.tpl_loaded_server, t.name, t.server) : fmt(T.tpl_loaded, t.name), "ok");
});

$("tpl-save").addEventListener("click", async () => {
  let request;
  try { request = JSON.parse($("push-request").value); } catch (e) { note("tpl-note", fmt(T.bad_json, e.message), "bad"); return; }
  const name = await ask({ title: T.tpl_name.replace(/:\s*$/, ""), input: { value: $("tpl-list").value || "" }, ok: T.save });
  if (!name) return;
  let required_env;
  try { required_env = requiredEnv(); } catch { note("tpl-note", T.required_invalid, "bad"); return; }
  const r = await call("/api/templates", { name, required_env, request, count: Number($("push-count").value) || 1, server: selected || null });
  note("tpl-note", r.ok ? fmt(T.tpl_saved, r.data.name) : r.data.error, r.ok ? "ok" : "bad");
  await refresh();
  if (r.ok) $("tpl-list").value = r.data.name;
});

$("tpl-delete").addEventListener("click", async () => {
  const name = $("tpl-list").value;
  if (!name || !(await ask({ text: fmt(T.tpl_confirm_delete, name), ok: T.do_delete, danger: true }))) return;
  const r = await call("/api/templates/remove", { name });
  note("tpl-note", r.ok ? "" : r.data.error, r.ok ? "muted" : "bad");
  refresh();
});

// ---- values

let kvNames = "";
export function renderKv() {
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

export const KV_REF = /\{\{\s*kv\.([A-Za-z0-9_.-]+)\s*\}\}/g;
function shaped(value, i, run) {
  if (typeof value === "string") return value.replace(KV_REF, (_, n) => "REPLACE_ME_" + n).split("{i}").join(i).split("{run}").join(run);
  if (Array.isArray(value)) return value.map((v) => shaped(v, i, run));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, shaped(v, i, run)]));
  return value;
}
// {run} as the monitor makes it: the UTC time, 20261130-142205.
export const runNow = () => new Date().toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");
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
  if (!image || !(await ask({ text: fmt(T.confirm_image, image, shownName(selected)), ok: T.image_pull }))) return;
  const r = await call("/api/images/pull", { name: selected, image });
  if (!r.ok) { note("image-state", [r.data.status, r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad"); return; }
  clearInterval(imageTimer);
  let tries = 0;
  imageTimer = setInterval(async () => {
    if (document.hidden) return;
    const now = await checkImage();
    if (now !== "pulling" || ++tries > 200) clearInterval(imageTimer);
  }, 3000);
  checkImage();
});

let lastEnvCheck = null;
async function readEnvCheck() {
  if (!lastEnvCheck) return;
  const {name, id, epoch} = lastEnvCheck;
  if (epoch !== selectionEpoch) return;
  $("env-check").disabled = true;
  $("env-check-read").disabled = true;
  try {
    for (let i = 0; i < 60; i++) {
      if (epoch !== selectionEpoch) return;
      const r = await call("/api/env/result", {name, id});
      if (epoch !== selectionEpoch) return;
      if (!r.ok) { note("env-check-result", `${r.data.error} [${id}]`, "bad"); return; }
      if (r.data.state === "complete") {
        const rows = r.data.variables;
        note("env-check-result", `${name}: ` + rows.map((v) => `${v.name}: ${T["env_check_" + v.state]}`).join("; "), rows.every((v) => v.state === "equal") ? "ok" : "bad");
        $("env-check-read").hidden = true;
        return;
      }
      await new Promise((resolve) => setTimeout(resolve, 2000));
    }
    if (epoch === selectionEpoch) note("env-check-result", `${T.env_check_expired} [${id}]`, "warn");
  } finally {
    if (epoch === selectionEpoch) $("env-check").disabled = $("env-check-read").disabled = false;
  }
}
$("env-check-read").addEventListener("click", readEnvCheck);
$("env-check").addEventListener("click", async () => {
  let request;
  try { request = JSON.parse($("push-request").value); } catch { note("env-check-result", T.required_invalid, "bad"); return; }
  const name = selected;
  if (!name) return;
  const epoch = selectionEpoch;
  if (!(await ask({text: T.env_check_confirm, details: `${name} — ${request.image || "–"}`, ok: T.env_check})) || epoch !== selectionEpoch) return;
  $("env-check").disabled = true;
  try {
    const started = await call("/api/env/check", {name, request});
    if (epoch !== selectionEpoch) return;
    if (!started.ok) { note("env-check-result", started.data.error, "bad"); return; }
    lastEnvCheck = {name, id: started.data.id, epoch};
    $("env-check-read").hidden = false;
    note("env-check-result", `${T.env_check_pending} ${name}: ${started.data.id}`, "muted");
    await readEnvCheck();
  } finally { if (epoch === selectionEpoch) $("env-check").disabled = false; }
});
