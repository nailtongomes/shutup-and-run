// Ended jobs: the filters, the table and its CSV.
import { $, bytes, esc, fmt, iso, span, stamp, store, when } from "/ui/core.js";
import { atLeast, call, csv, download, endHint, flash, isBad, resultOf, selected, state, T } from "/page/state.js";
import { runNow } from "/page/push.js";
import { render } from "/page/fleet.js";
import { median, track, trackOpen } from "/page/burst.js";

export const PERIODS = ["all", "h1", "today", "h24"];
export const endedPrefs = {
  failed: store.get("monitor.ended.failed") === "1", limit: Number(store.get("monitor.ended.limit")) || 20, search: "",
  period: PERIODS.includes(store.get("monitor.ended.period")) ? store.get("monitor.ended.period") : "all", reason: "", image: "",
  short: store.get("monitor.ended.short") === "1",
};
// 0.3.11: a run under a minute found nothing to do, or its container did not
// start: out of the list until the person asks for them.
const SHORT_SECS = 60;
const isShort = (j) => (j.duration_secs ?? 0) < SHORT_SECS;
if (![20, 100, 500].includes(endedPrefs.limit)) endedPrefs.limit = 20;
const endedMost = (s) => (atLeast(s.health && s.health.version, "0.2.67") ? 2000 : 500);

// Sorting by a column, the person's click: none, then up, then down.
export const sorts = { ended: { col: "", dir: 1 } };
function sorted(rows, which) {
  const { col, dir } = sorts[which];
  if (!col) return rows;
  const value = (j) => (col === "job_key" ? j.label ?? j.job_key : j[col]);
  return [...rows].sort((x, y) => {
    const a = value(x), b = value(y);
    if (a == null || b == null) return a == null ? (b == null ? 0 : 1) : -1;
    return (typeof a === "number" && typeof b === "number" ? a - b : String(a).localeCompare(String(b))) * dir;
  });
}
const th = (which, col, text) => {
  const s = sorts[which];
  const mark = s.col === col ? (s.dir > 0 ? " ▲" : " ▼") : "";
  return `<th scope="col"${s.col === col ? ` aria-sort="${s.dir > 0 ? "ascending" : "descending"}"` : ""}><button type="button" class="sort" data-sort="${which}:${col}">${esc(text)}${mark}</button></th>`;
};
// A job's name for people (0.2.67, `COMPUTERNAME` of its env) above its key.
const named = (j, find) => {
  const key = j.job_key == null ? "–" : find ? `<button type="button" class="cell" data-find="${esc(j.job_key)}">${esc(j.job_key)}</button>` : esc(j.job_key);
  return j.label ? `<b>${esc(j.label)}</b><div class="muted small">${key}</div>` : key;
};

const reasonOf = (j) => (j.oom_killed ? "OOM" : j.reason ?? "–");
function endedMatch(j, now) {
  if (endedPrefs.failed && !isBad(j)) return false;
  if (endedPrefs.reason && reasonOf(j) !== endedPrefs.reason) return false;
  if (endedPrefs.image && j.image !== endedPrefs.image) return false;
  if (endedPrefs.period !== "all") {
    const since = endedPrefs.period === "today" ? new Date().setHours(0, 0, 0, 0) / 1000 : now - (endedPrefs.period === "h1" ? 3600 : 86400);
    if (!j.ended_at || j.ended_at < since) return false;
  }
  const q = endedPrefs.search.trim().toLowerCase();
  return !q || [j.id, j.job_key, j.label, j.concurrency_key, j.image, j.reason, j.exit_code].some((v) => v != null && String(v).toLowerCase().includes(q));
}

// More of a server's ended jobs than the polling keeps: for the card when
// the person asks for 100 or 500, and to follow a burst. At most one call
// per server per round of polling.
export const extra = {};
const fetching = {};
function endedNeed(name) {
  let need = name === selected && endedPrefs.limit > 20 ? endedPrefs.limit : 0;
  if (track && track.server === name && trackOpen()) need = Math.max(need, Math.min(500, track.jobs.length + 50));
  return need;
}
export async function fetchExtra() {
  for (const s of state.servers || []) {
    const need = endedNeed(s.name);
    const x = extra[s.name];
    if (!need || !s.ended || s.code || fetching[s.name]) continue;
    if (x && x.limit >= need && state.now - x.at < state.poll_secs) continue;
    fetching[s.name] = true;
    const r = await call("/api/ended", { name: s.name, limit: need });
    fetching[s.name] = false;
    if (r.ok && r.data.answer && Array.isArray(r.data.answer.jobs)) {
      extra[s.name] = { limit: need, at: state.now, jobs: r.data.answer.jobs };
      render();
    }
  }
}

function endedRows(s) {
  if (!s.ended) return null;
  const x = extra[s.name];
  const jobs = endedPrefs.limit > 20 && x && x.limit >= endedPrefs.limit ? x.jobs : s.ended.jobs || [];
  // The short ones do not use up the rows asked for: the next ones come in.
  const rows = [], hidden = [];
  for (const j of jobs) {
    if (rows.length >= endedPrefs.limit) break;
    (endedPrefs.short || !isShort(j) ? rows : hidden).push(j);
  }
  return { rows, hidden };
}

// The choices of a filter, from the rows there are; the one chosen stays.
function options(id, values, chosen) {
  const list = [...new Set(values.filter((v) => v != null))].sort();
  if (chosen && !list.includes(chosen)) list.unshift(chosen);
  const html = `<option value="">${esc(T.f_any)}</option>` + list.map((v) => `<option value="${esc(v)}">${esc(v)}</option>`).join("");
  const el = $(id);
  if (el.dataset.html !== html) { el.innerHTML = html; el.dataset.html = html; }
  el.value = chosen;
}

function endedStats(jobs) {
  if (!jobs.length) return "";
  jobs = jobs.filter(j => resultOf(j) !== "cancelled");
  if (!jobs.length) return "";
  const ok = jobs.filter((j) => !isBad(j)).length;
  const took = jobs.map((j) => j.duration_secs).filter((v) => v != null).sort((a, b) => a - b);
  const peak = Math.max(0, ...jobs.map((j) => j.memory_peak_bytes || 0));
  const p90 = took.length ? took[Math.min(took.length - 1, Math.ceil(0.9 * took.length) - 1)] : null;
  return fmt(T.ended_stats, Math.round((100 * ok) / jobs.length), took.length ? span(median(took)) : "–", p90 != null ? span(p90) : "–", peak ? bytes(peak) : "–");
}

export function renderEnded(s) {
  const read = endedRows(s);
  const all = read && read.rows;
  // Closed, the card is one line: how many ended and how many failed.
  const both = read ? [...read.rows, ...read.hidden] : [];
  const failed = both.filter(isBad).length;
  $("ended-summary").textContent = all === null ? "" : fmt(failed ? T.ended_sum : T.ended_sum_ok, both.length, failed);
  const cancelled = both.filter(j => resultOf(j) === "cancelled").length;
  if (cancelled) $("ended-summary").textContent += " · " + fmt(T.cancel_count, cancelled);
  $("ended-summary").className = `small ${failed ? "bad" : "muted"}`;
  if (s.ended_failed && all) $("ended-summary").textContent += " · " + T.stale_data;
  $("ended-hidden").hidden = true;
  if (all === null) { $("ended-count").textContent = ""; $("ended-stats").textContent = ""; $("ended-table").innerHTML = `<p class="muted small">${esc(s.ended_unsupported ? T.old_server : s.ended_failed ? T.partial_ended : T.pending_read)}</p>`; return; }
  options("ended-reason", all.map(reasonOf), endedPrefs.reason);
  options("ended-image", all.map((j) => j.image), endedPrefs.image);
  $("ended-csv").title = fmt(T.csv_ended_title, endedMost(s));
  const jobs = sorted(all.filter((j) => endedMatch(j, state.now)), "ended");
  $("ended-count").textContent = fmt(T.ended_shown, jobs.length, all.length);
  $("ended-stats").textContent = endedStats(jobs);
  // What the other filters would show, said with how many of them failed.
  const hidden = read.hidden.filter((j) => endedMatch(j, state.now));
  const bad = hidden.filter(isBad).length;
  $("ended-hidden").hidden = !hidden.length;
  $("ended-hidden").innerHTML = hidden.length ? `<span class="${bad ? "warn" : "muted"}">${esc(fmt(bad ? T.ended_hidden_bad : T.ended_hidden, hidden.length, bad))}</span> <button type="button" class="small" data-ended-short>${esc(T.ended_show)}</button>` : "";
  if (!jobs.length) { $("ended-table").innerHTML = `<p class="muted">${esc(all.length ? "–" : T.no_ended)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr>
    <th>${esc(T.id)}</th>${th("ended", "job_key", T.job_key)}${th("ended", "concurrency_key", T.ckey)}${th("ended", "image", T.image)}
    ${th("ended", "reason", T.reason)}${th("ended", "exit_code", T.exit)}${th("ended", "ended_at", T.ended_at)}${th("ended", "duration_secs", T.duration)}${th("ended", "cpu_ms", T.cpu)}${th("ended", "memory_peak_bytes", T.mem_peak)}<th scope="col">${esc(T.actions)}</th></tr></thead><tbody>`;
  for (const j of jobs) {
    out += `<tr><td class="mono" title="${esc(j.id)}">${esc(String(j.id).slice(0, 12))}</td>
      <td class="mono">${named(j, true)}</td><td class="mono">${esc(j.concurrency_key ?? "–")}</td>
      <td class="mono"><button type="button" class="cell" data-find="${esc(j.image)}">${esc(j.image)}</button>${j.image_id ? `<div class="small muted" title="${esc(j.image_id)}">${esc(j.image_id.slice(0, 19))}…</div>` : ""}</td><td class="${isBad(j) ? "warn" : resultOf(j) === "cancelled" ? "muted" : "ok"}" title="${esc(endHint(j))}">${esc(j.reason ?? "–")}${j.oom_killed ? " (OOM)" : ""}</td>
      <td class="${j.exit_code === 0 ? "" : "warn"}">${esc(j.exit_code ?? "–")}</td>
      <td title="${esc(when(j.ended_at))}">${j.ended_at ? esc(stamp(j.ended_at)) : "–"}</td><td>${j.duration_secs != null ? esc(span(j.duration_secs)) : "–"}</td>
      <td>${j.cpu_ms != null ? esc((j.cpu_ms / 1000).toFixed(1) + " s") : "–"}</td><td>${esc(bytes(j.memory_peak_bytes))}</td>
      <td><button type="button" class="small" data-log="${esc(j.id)}">${esc(T.log)}</button>
        <button type="button" class="small" data-reuse="${esc(j.id)}" data-repeat="${esc(j.repeat_id ?? "")}">${esc(T.reuse)}</button></td></tr>`;
  }
  $("ended-table").innerHTML = out + `</tbody></table></div>`;
}

// The CSV: asked of the server when the person clicks, up to 2000 ended
// jobs (500 from a server before 0.2.67), with the card's filters.
export async function endedCsv(button) {
  const s = state && (state.servers || []).find((x) => x.name === selected);
  if (!s || !s.ended) return;
  const most = endedMost(s);
  button.disabled = true;
  const r = await call("/api/ended", { name: s.name, limit: most });
  button.disabled = false;
  const got = r.ok && r.data.answer && Array.isArray(r.data.answer.jobs) ? r.data.answer.jobs : null;
  if (!got) { flash([r.data.error || T.csv_failed, r.data.hint].filter(Boolean).join(" — "), "bad"); return; }
  const rows = sorted(got.filter((j) => (endedPrefs.short || !isShort(j)) && endedMatch(j, state.now)), "ended")
    .map((j) => Object.assign({}, j, { started_at: iso(j.started_at), ended_at: iso(j.ended_at) }));
  const cols = ["id", "label", "job_key", "concurrency_key", "image", "reason", "exit_code", "oom_killed", "started_at", "ended_at", "duration_secs",
    "cpu_ms", "memory_peak_bytes", "network_bytes", "disk_bytes", "repeat_id"];
  download(new Blob([csv(rows, cols)], { type: "text/csv" }), `shutup-and-run-${s.name}-ended-${runNow()}.csv`.replace(/[^A-Za-z0-9._-]+/g, "_"));
  flash(fmt(most < 2000 ? T.csv_ended_old : T.csv_ended_done, rows.length, got.length), most < 2000 ? "warn" : "ok");
}

export function endedChanged() {
  store.set("monitor.ended.failed", endedPrefs.failed ? "1" : "0");
  store.set("monitor.ended.limit", String(endedPrefs.limit));
  store.set("monitor.ended.period", endedPrefs.period);
  store.set("monitor.ended.short", endedPrefs.short ? "1" : "0");
  const s = state && (state.servers || []).find((x) => x.name === selected);
  if (s && s.health) renderEnded(s);
  if (state) fetchExtra();
}
// Closed by default: the home page is the servers and what runs now.
$("ended-card").open = store.get("monitor.ended.open") === "1";
$("ended-card").addEventListener("toggle", (e) => store.set("monitor.ended.open", e.target.open ? "1" : "0"));
$("ended-period").value = endedPrefs.period;
$("ended-failed").addEventListener("change", (e) => { endedPrefs.failed = e.target.checked; endedChanged(); });
export const showShort = (on) => { endedPrefs.short = $("ended-short").checked = on; endedChanged(); };
$("ended-short").addEventListener("change", (e) => showShort(e.target.checked));
$("ended-search").addEventListener("input", (e) => { endedPrefs.search = e.target.value; endedChanged(); });
$("ended-limit").addEventListener("change", (e) => { endedPrefs.limit = Number(e.target.value) || 20; endedChanged(); });
$("ended-period").addEventListener("change", (e) => { endedPrefs.period = PERIODS.includes(e.target.value) ? e.target.value : "all"; endedChanged(); });
$("ended-reason").addEventListener("change", (e) => { endedPrefs.reason = e.target.value; endedChanged(); });
$("ended-image").addEventListener("change", (e) => { endedPrefs.image = e.target.value; endedChanged(); });
