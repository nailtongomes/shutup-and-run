// A burst: its checks, its sending and following its jobs.
import { $, ask, esc, fmt, iso, span } from "/ui/core.js";
import { call, csv, download, flash, machineProblem, note, outcome, resultOf, selected, selectionEpoch, serverName,
  shownName, state, T } from "/page/state.js";
import { KV_REF, openPush, requiredEnv, runNow } from "/page/push.js";
import { alertsOn } from "/page/notices.js";
import { refresh, selectServer } from "/page/fleet.js";
import { extra } from "/page/ended.js";

// ---- a burst

// What the page already knows, and one read of the image: whether the
// burst would fit now. It changes nothing; the server decides.
async function preflight(request, count, s) {
  const out = [];
  const add = (cls, text, fix) => out.push({ cls, text, fix });
  try {
    const required = requiredEnv();
    if (!required || Array.isArray(required) || typeof required !== "object" || Object.values(required).some((v) => typeof v !== "boolean")) throw new Error();
    for (const [name, allowEmpty] of Object.entries(required)) {
      const value = request.env?.[name];
      if (typeof value !== "string" || (!allowEmpty && value === "")) add("bad", fmt(T.required_missing, name));
    }
  } catch { add("bad", T.required_invalid); }
  const missing = [...new Set([...JSON.stringify(request).matchAll(KV_REF)].map((m) => m[1]))].filter((n) => !(state.kv || []).includes(n));
  if (missing.length) add("bad", fmt(T.check_kv, missing.join(", ")));
  if (s.code) { add("bad", fmt(T.check_down, T.codes[s.code] || s.code)); return out; }
  const h = s.health;
  if (!h) return out;
  if (h.draining) add("bad", T.check_paused, `<button type="button" class="small" data-drain="false">${esc(T.fix_resume)}</button>`);
  const problem = machineProblem(h.machine);
  if (problem) add("bad", problem);
  if (request.repeat && typeof request.repeat.cron === "string") {
    if (h.repeats_scheduled === undefined) add("bad", T.check_cron_old);
    else add("ok", fmt(T.check_cron, h.repeats_scheduled, 200));
  } else if (request.repeat) {
    if (h.repeats === undefined) add("bad", T.check_repeat_old);
    else if (h.repeats - (h.repeats_scheduled || 0) + count > h.slots_total) add("warn", fmt(T.check_repeat_full, count, h.slots_total, h.repeats - (h.repeats_scheduled || 0)));
    else add("ok", fmt(T.check_repeat, count, h.repeats - (h.repeats_scheduled || 0), h.slots_total));
  }
  const free = h.slots_free ?? 0, total = h.slots_total ?? 0;
  if (free >= count) add("ok", fmt(T.check_fit, count, free, total));
  else if (free > 0) add("warn", fmt(T.check_partial, free, count, free, total, count - free));
  else add("warn", fmt(T.check_none, h.slots_used, total));
  const key = request.concurrency_key;
  if (typeof key === "string" && !key.includes("{i}") && !key.includes("{run}")) {
    const n = ((s.jobs && s.jobs.jobs) || []).filter((j) => j.concurrency_key === key).length;
    const limit = h.max_jobs_per_key;
    if (n + count > 1) add(limit != null && n + count > limit ? "warn" : "muted",
      limit == null ? fmt(T.key_unknown, key, n) : fmt(T.key_limit, key, n, limit));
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
  const epoch = selectionEpoch;
  $("push-check").disabled = true;
  const checks = await preflight(request, Number($("push-count").value) || 1, s);
  if (epoch !== selectionEpoch) return;
  renderChecks(checks, serverName(s));
  $("push-check").disabled = false;
});

// Several jobs cancelled after one confirmation: each its own DELETE, one
// after another, stopping where the rest would get the same answer.
const STOPS = ["MONITOR_TOKEN_REJECTED", "MONITOR_BANNED", "MONITOR_CERT_CHANGED", "MONITOR_UNREACHABLE"];
export async function cancelMany(server, ids, label) {
  if (!ids.length || !(await ask({ text: fmt(T.confirm_cancel_many, ids.length, label, shownName(server)), ok: T.do_cancel_many, cancel: T.keep, danger: true, typed: shownName(server) }))) return;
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
  const target = state?.servers.find((x) => x.name === selected);
  if (!target) return;
  if (typeof request?.image !== "string" || !request.image.trim()) {
    out.textContent = T.image_required;
    return;
  }
  const epoch = selectionEpoch;
  const count = Number($("push-count").value) || 1;
  $("push-send").disabled = true;
  const checks = await preflight(request, count, target);
  if (epoch !== selectionEpoch) return;
  $("push-send").disabled = false;
  renderChecks(checks, serverName(target));
  let required_env;
  try { required_env = requiredEnv(); } catch { out.textContent = T.required_invalid; return; }
  if (checks.some((c) => c.cls === "bad")) { out.textContent = T.preflight_failed; return; }
  const summary = [fmt(T.execution_summary, serverName(target), request.image || "–", request.cpu || "default", request.memory || "default", request.timeout_secs || "default"),
    fmt(T.execution_env, Object.keys(request.env || {}).join(", ") || "–"),
    fmt(T.execution_refs, [...new Set([...JSON.stringify(request).matchAll(KV_REF)].map((m) => m[1]))].join(", ") || "–"),
    fmt(T.execution_proxy, Object.keys(request.env || {}).filter((n) => /^(HTTP_PROXY|HTTPS_PROXY|ALL_PROXY|EGRESS_PROXY_URL)$/i.test(n)).join(", ") || "–"),
    request.repeat ? JSON.stringify(request.repeat) : T.execution_once];
  const lines = [...summary, ...checks.map((c) => `${MARK[c.cls]} ${c.text}`)].join("\n");
  if (!(await ask({ text: fmt(T.confirm_push, count, serverName(target)) + " " + T.execute_notice, details: lines, ok: T.execute_now }))) return;
  if (epoch !== selectionEpoch || state.servers.find(entry => entry.name === target.name)?.binding !== target.binding) return;
  const server = target.name;
  $("push-send").disabled = true;
  out.innerHTML = `<p class="muted">${esc(T.pushing)}</p>`;
  const r = await call("/api/push", { name: server, request, count, required_env });
  if (epoch !== selectionEpoch) return;
  $("push-send").disabled = false;
  if (!r.ok) { out.innerHTML = `<p class="bad">${esc([r.data.error, r.data.hint].filter(Boolean).join(" — "))}</p>`; return; }
  const d = r.data;
  const key = typeof request.job_key === "string" ? request.job_key : null;
  const hasRun = JSON.stringify(request).includes("{run}");
  let html = `<p class="${d.accepted || d.already_there || d.scheduled ? "ok" : "warn"}">${esc(fmt(T.push_done, d.sent, d.asked, d.accepted, d.already_there))}</p>`;
  if (hasRun && d.run) html += `<p class="muted small">${esc(fmt(T.run_label, d.run))}</p>`;
  if (d.scheduled) html += `<p class="ok">${esc(fmt(T.push_scheduled, d.scheduled))}</p>`;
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
      ? { i: j.i, job_key: j.job_key, id: j.id, state: resultOf({ reason: j.job_reason, exit_code: j.exit_code }), reason: j.job_reason, exit: j.exit_code }
      : { i: j.i, job_key: j.job_key, id: j.id, state: "waiting" }),
  } : null;
  if (track) track.done = !trackOpen();
  renderTrack();
  setTimeout(refresh, 1500);
}
$("push-send").addEventListener("click", sendBurst);

// The same request with {run} in its job_key: a new job, where the key
// alone answers 200 with the one that ran.
export function newRun() {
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

export let track = null;
export const trackOpen = () => !!track && track.jobs.some((j) => j.state === "waiting" || j.state === "running");
export function updateTrack() {
  if (!track) return;
  if (!trackOpen()) { renderTrack(); return; }
  const s = (state.servers || []).find((x) => x.name === track.server);
  if (!s) return;
  const running = new Set(((s.jobs && s.jobs.jobs) || []).map((j) => j.id));
  const ended = new Map();
  for (const j of ((extra[s.name] && extra[s.name].jobs) || []).concat((s.ended && s.ended.jobs) || [])) ended.set(j.id, j);
  for (const t of track.jobs) {
    if (["ok","failed","cancelled"].includes(t.state)) continue;
    const e = ended.get(t.id);
    if (e) {
      Object.assign(t, { state: resultOf(e), reason: e.reason, exit: e.exit_code, oom: e.oom_killed,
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
    const server = track.server;
    note.onclick = () => { window.focus(); if (selectServer(server)) openPush(); note.close(); };
  } catch (_) { /* not shown */ }
}
export function median(sorted) {
  const m = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[m] : (sorted[m - 1] + sorted[m]) / 2;
}
function renderTrack() {
  const box = $("push-track");
  if (!track || track.server !== selected) { box.replaceChildren(); return; }
  const n = (c) => track.jobs.filter((j) => j.state === c).length;
  const cls = { ok: "ok", cancelled:"muted", failed: "bad", running: "warn", waiting: "muted" };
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
    <p class="small">${esc(fmt(T.track_summary, n("running"), n("ok"), n("failed"), n("waiting")))}${n("cancelled") ? " · "+esc(fmt(T.cancel_count,n("cancelled"))) : ""}</p>
    ${open ? "" : `<p class="${n("failed") ? "warn" : "ok"}">${esc(fmt(T.track_done, n("ok"), n("failed")))}</p>`}
    ${took.length ? `<p class="small muted">${esc(fmt(T.track_stats, span(median(took)), span(took[took.length - 1])))}</p>` : ""}
    ${why ? `<p class="small warn">${esc(fmt(T.track_reasons, why))}</p>` : ""}
    <div class="row">${open ? `<button type="button" class="small danger" data-cancel-burst="">${esc(fmt(T.cancel_burst, open))}</button>` : ""}
      <button type="button" class="small" data-csv="burst">${esc(T.csv)}</button></div>
    <div class="table-wrap track"><table><tbody>${shown.map((j) => `<tr><td>${esc(j.i)}</td>
      <td class="mono">${esc(j.job_key ?? "–")}</td><td class="mono" title="${esc(j.id)}">${esc(String(j.id).slice(0, 12))}</td>
      <td class="${cls[j.state]}">${esc(T["track_" + j.state])}</td>
      <td class="small muted">${["ok","failed","cancelled"].includes(j.state) ? esc(outcome({ reason: j.reason, exit_code: j.exit, oom_killed: j.oom })) : ""}</td>
      <td><button type="button" class="small" data-log="${esc(j.id)}" data-server="${esc(track.server)}">${esc(T.log)}</button></td></tr>`).join("")}</tbody></table></div>
    ${track.jobs.length > shown.length ? `<p class="muted small">… ${esc(track.jobs.length - shown.length)}</p>` : ""}`;
}

export function csvOut(which) {
  let rows, cols, name;
  if (which === "burst" && track) {
    rows = track.jobs.map((j) => ({ i: j.i, job_key: j.job_key, id: j.id, state: j.state, reason: j.reason, exit_code: j.exit, oom_killed: j.oom,
      duration_secs: j.duration, cpu_ms: j.cpu_ms, memory_peak_bytes: j.memory_peak, ended_at: iso(j.ended_at) }));
    cols = ["i", "job_key", "id", "state", "reason", "exit_code", "oom_killed", "duration_secs", "cpu_ms", "memory_peak_bytes", "ended_at"];
    name = `shutup-and-run-${track.server}-burst-${track.run || runNow()}.csv`;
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
  const epoch = selectionEpoch;
  const r = await call("/api/local/task", { name });
  if (epoch !== selectionEpoch) return;
  if (!r.ok) { note.className = "small bad"; note.textContent = r.data.error; return; }
  $("push-request").value = JSON.stringify(r.data.request, null, 2);
  $("required-env").value = "{}";
  const missing = r.data.missing || [];
  note.className = missing.length ? "small warn" : "small ok";
  note.textContent = fmt(T.local_loaded_plain, name) + (missing.length ? " " + fmt(T.local_missing, missing.join(", ")) : "");
});
