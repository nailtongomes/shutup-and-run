// One server: its card, its charts and what runs on it.
import { $, bytes, clock, esc, fmt, LANG, span, when } from "/ui/core.js";
import { age, atLeast, counted, flagMark, jobFlags, jobName, labelChips, newest, onWindows, partialReadings,
  serverName, state, systemMark, T } from "/page/state.js";
import { serverStatus } from "/page/fleet.js";
import { filesNear } from "/page/files.js";

export function detail(s) {
  const id = esc(s.name);
  const status = serverStatus(s);
  const name = esc(serverName(s));
  const h = s.health;
  const admin = h?.machine?.profile === "server";
  const old = admin && !atLeast(h.version, newest());
  // A panel of this card (its fields stay across the readings, below).
  const panel = (card, text) => `<button type="button" data-panel="${card}" aria-controls="${card}" aria-expanded="${$(card).open}">${esc(text)}</button>`;
  return `<div class="selected-server">
    <div><h2 id="server-heading">${systemMark(s)}${name}</h2><p class="server-health ${status.tone}"><span class="dot ${status.tone}" aria-hidden="true"></span>${esc(status.label)}
      <span class="server-facts-line"><span class="mono">${esc(s.url)}</span>${h ? ` · ${serverVersion(h.version)}` : ""}</span></p>${s.labels?.length ? `<div class="label-chips" id="server-labels" role="group" aria-label="${esc(T.labels)}">${labelChips(s)}</div>` : ""}</div>
    <button type="button" data-whole-fleet>${esc(T.whole_fleet)}</button>
  </div>
  <div class="server-actions" role="group" aria-label="${esc(T.server_actions)}">
    <button type="button" class="primary" data-push-server="${id}">${esc(T.push_task)}</button>
    ${state.web && state.web_screen && h?.desktop ? `<button type="button" data-desktop="watch">${esc(T.desktop_watch)}</button>
    <button type="button" data-desktop="control">${esc(T.desktop_control)}</button>` : ""}
    ${s.stopped ? `<button type="button" data-retry="${id}">${esc(T.retry)}</button>` : ""}
    ${h ? `<button type="button" data-drain="${h.draining ? "false" : "true"}" data-machine="${id}">${esc(h.draining ? T.resume : T.pause)}</button>` : ""}
    ${admin ? `<button type="button" data-upgrade="1" title="${esc(T.upgrade_title)}">${esc(old ? fmt(T.upgrade_to, newest()) : T.upgrade)}</button>` : ""}
    ${h?.remote_restart ? `<button type="button" data-restart="1">${esc(T.restart)}</button>` : ""}
    ${h?.local_scripts || (admin && onWindows(s) && h.local_scripts === false) ? `<button type="button" data-scripts="${id}">${esc(T.scripts_open)}</button>` : ""}
    ${h?.robot_files !== undefined && admin ? `<button type="button" data-files="${id}">${esc(T.files_open)}</button>` : ""}
    ${admin ? `<button type="button" data-permits="${id}">${esc(T.permits_open)}</button>` : ""}
    ${onWindows(s) ? "" : panel("tools-card", T.image_pull)}
    ${admin ? panel("server-admin-card", T.server_admin) : ""}
    <button type="button" data-edit="${id}">${esc(T.edit_server)}</button>
    <button type="button" data-share="${id}">${esc(T.share)}</button>
    <button type="button" class="danger" data-remove="${id}">${esc(T.remove)}</button>
  </div>
  ${state.web && !state.web_screen && h?.desktop ? `<p class="small muted" id="desktop-no-url">${esc(T.desktop_no_url)}</p>` : ""}
  ${state.web && state.web_screen && h?.desktop ? screenCost(h) : ""}
  ${state.web && h?.desktop && s.desktop_hint ? `<p class="small warn" id="desktop-problem">${esc(fmt(T.desktop_problem, s.desktop_hint))}</p>` : ""}
  ${(state.desktops || []).filter((o) => o.server === s.name).map((o) => `<p class="small desktop-open">${esc(fmt(o.control ? T.desktop_controlling : T.desktop_watching, clock(o.since)))}
    <button type="button" data-desktop-end="${o.id}">${esc(T.desktop_end)}</button></p>`).join("")}
  <div class="small muted">${esc(T.read_ages)} · ${esc([[T.age_health,s.ok_at],[T.age_repeat,s.repeats_at],[T.age_ended,s.ended_at],[T.age_diag,s.diagnostics_at]]
    .filter(([,at]) => at).map(([label,at]) => label+" "+age(at)).join(" · ") || T.pending_read)}</div>
  ${partialReadings(s).length ? `<div class="small warn">${esc(partialReadings(s).join(" · "))}</div>` : ""}
  ${s.detail ? `<p class="small muted">${esc(s.detail)}</p>` : ""}
  ${s.hint ? `<p class="small muted">${esc(s.hint)}</p>` : ""}
  ${filesNear(h?.robot_files) ? `<p class="small warn">${esc(fmt(T.files_near, bytes(h.robot_files.used_bytes), bytes(h.robot_files.limit_bytes)))} <button type="button" class="small" data-files="${id}">${esc(T.files_open)}</button></p>` : ""}
  ${appsLine(h?.apps)}
  ${h ? machineReadings(s, status) : ""}`;
}
/** The micro apps in this server's slots (1.5.0), those not well by name. */
function appsLine(apps) {
  if (!apps?.total) return "";
  const ill = (apps.list || []).filter((a) => ["restarting", "down", "silent", "full"].includes(a.state)).map((a) => a.name);
  return `<p class="small${ill.length ? " bad" : " muted"}">${esc(fmt(T.apps_line, apps.on))}${ill.length ? ` · ${esc(fmt(T.apps_trouble, ill.join(", ")))}` : ""}${state.web ? ` · <a href="/apps">${esc(T.apps_link)}</a>` : ""}</p>`;
}

// The two panels of the server's card, opened from its actions: one at a
// time, closed out of the way.
const PANELS = ["tools-card", "server-admin-card"];
export function openPanel(card, open = true) {
  for (const id of PANELS) $(id).open = open && id === card;
  paintPanels();
}
function paintPanels() {
  for (const el of document.querySelectorAll("#detail [data-panel]")) el.setAttribute("aria-expanded", String($(el.dataset.panel).open));
}
for (const id of PANELS) $(id).addEventListener("toggle", paintPanels);

// 0.4.2: what a server's own service takes, and the program that shows its
// desktop, with the screen closed and the last time it was open.
const coresText = (n) => Number(n).toLocaleString(LANG === "pt" ? "pt-BR" : "en-US", { maximumFractionDigits: 2 });
const useText = (u) => fmt(T.own_use, bytes(u.memory_bytes), coresText(u.cpu_cores));
function screenText(own) {
  const last = own?.last_screen;
  return last ? fmt(T.last_screen, bytes(last.memory_bytes), coresText(last.cpu_cores), coresText(last.cpu_cores_peak),
    `${bytes(last.sent_bytes / Math.max(1, last.secs))}/s`, span(last.secs)) : "";
}

/** Before the person opens the screen: what it will take, and what there is. */
function screenCost(h) {
  const own = h?.own_use;
  if (!own?.remote && !own?.last_screen) return "";
  const cost = screenText(own) || fmt(T.screen_unmeasured, bytes(own.remote.memory_bytes));
  return `<p class="small muted" id="desktop-cost">${esc(`${cost} ${fmt(T.screen_free, bytes(h.machine?.memory_available_bytes))}`)}</p>`;
}

function ownLines(h) {
  const m = h?.machine || {}, own = h?.own_use;
  return `${m.max_job_memory_bytes ? `<dt>${esc(T.per_job)}</dt><dd>${esc(`${m.max_job_cpus != null ? fmt(T.cpus, coresText(m.max_job_cpus)) + " · " : ""}${bytes(m.max_job_memory_bytes)}`)}</dd>` : ""}
    ${own?.service ? `<dt>${esc(T.own_service)}</dt><dd>${esc(useText(own.service))}</dd>` : ""}
    ${own?.remote ? `<dt>${esc(own.screens_open ? T.own_remote_open : T.own_remote)}</dt><dd>${esc(useText(own.remote))}</dd>` : ""}
    ${own?.last_screen ? `<dt>${esc(T.own_screen)}</dt><dd class="small">${esc(screenText(own))}</dd>` : ""}
    ${m.network_bytes_per_sec != null ? `<dt>${esc(T.machine_network)}</dt><dd>${esc(`${bytes(m.network_bytes_per_sec)}/s`)}</dd>` : ""}`;
}

function machineReadings(s, status) {
  const h = s.health;
  const m = h.machine || {};
  const freeLine = fmt(T.free, h.slots_free) + (h.repeats_waiting ? " · " + counted("repeats_waiting", h.repeats_waiting) : "");
  const c = m.last_cleanup;
  return `<div class="tiles">
    ${tile(T.slots, fmt(T.slots_in_use, `${h.slots_used}/${h.slots_total}`), freeLine, bar(h.slots_used, h.slots_total, null, status.tone)
      + (h.capacity_admin && m.jobs_fit && m.jobs_fit.max < h.slots_total ? `<div class="sub warn">${esc(fmt(T.memory_only, m.jobs_fit.max))} <button type="button" class="small" data-capacity="${esc(s.name)}">${esc(T.capacity)}</button></div>` : ""))}
    ${m.load1 == null && m.cpu_busy_cores != null ? tile(T.cpu_busy, coresText(m.cpu_busy_cores), fmt(T.cpus, m.cpus ?? "–"))
      : onWindows(s) && m.load1 == null ? "" : tile(T.load, m.load1 == null ? "–" : Number(m.load1).toFixed(2), fmt(T.cpus, m.cpus ?? "–"))}
    ${tile(T.memory, bytes(m.memory_available_bytes), fmt(T.min_total, bytes(m.min_free_memory_bytes), bytes(m.memory_total_bytes)),
      m.memory_for_jobs_bytes == null ? "" : `<div class="sub">${esc(fmt(T.memory_held, bytes(m.memory_reserved_bytes), bytes(m.memory_for_jobs_bytes)))}</div>`)}
    ${tile(T.disk, bytes(m.disk_free_bytes), fmt(T.min, bytes(m.min_free_disk_bytes)))}
    ${tile(T.cleanup, c ? span(state.now - c.at) : T.never, c ? onWindows(s) ? fmt(T.freed, bytes(c.freed_bytes)) : fmt(T.cleaned, c.images, bytes(c.freed_bytes)) : "")}
  </div>`;
}

function tile(label, value, sub, extra, cls) {
  return `<div class="tile"><div class="label">${esc(label)}</div><div class="value ${cls || ""}">${esc(value)}</div><div class="sub">${esc(sub || "")}</div>${extra || ""}</div>`;
}

// A bar drawn by hand: a share of the whole, and the minimum as a tick.
export function bar(part, whole, min, cls) {
  if (!whole) return "";
  const w = Math.max(0, Math.min(100, (part / whole) * 100));
  const tick = min ? Math.max(0, Math.min(100, (min / whole) * 100)) : null;
  const color = cls === "bad" ? "var(--bad)" : cls === "warn" ? "var(--warn)" : "var(--ok)";
  return `<svg class="bar" viewBox="0 0 100 6" preserveAspectRatio="none" aria-hidden="true">
    <rect width="100" height="6" rx="3" fill="var(--line)"/><rect width="${w.toFixed(2)}" height="6" rx="3" fill="${color}"/>
    ${tick != null ? `<rect x="${(tick - 0.4).toFixed(2)}" width="0.8" height="6" fill="var(--limit)"/>` : ""}</svg>`;
}

// One line over the last 30 minutes, broken where the server did not answer.
const W = 600, H = 150, PAD = { l: 66, r: 8, t: 8, b: 20 };
function lineChart(name, points, value, top, limit, color, label, changingLimit) {
  const end = state.now, start = end - state.history_secs;
  const x = (at) => PAD.l + ((at - start) / (end - start)) * (W - PAD.l - PAD.r);
  const y = (v) => H - PAD.b - (top ? Math.min(v, top) / top : 0) * (H - PAD.t - PAD.b);
  function series(read) {
    let path = "", last = null;
    for (const p of points) {
      const gap = last && p.at - last.at > state.poll_secs * 3;
      path += `${!last || gap ? "M" : "L"}${x(p.at).toFixed(1)},${y(read(p)).toFixed(1)} `;
      last = p;
    }
    return path;
  }
  const last = points.at(-1);
  const grid = [0, 0.5, 1].map((f) => {
    const gy = y(top * f);
    return `<line x1="${PAD.l}" x2="${W - PAD.r}" y1="${gy}" y2="${gy}" stroke="var(--line)"/>
      <text x="${PAD.l - 6}" y="${gy + 4}" text-anchor="end" font-size="11" fill="var(--muted)">${esc(label(top * f))}</text>`;
  }).join("");
  const lim = limit ? `<line x1="${PAD.l}" x2="${W - PAD.r}" y1="${y(limit)}" y2="${y(limit)}" stroke="var(--limit)" stroke-dasharray="4 3"/>` : "";
  const dot = last ? `<circle cx="${x(last.at).toFixed(1)}" cy="${y(value(last)).toFixed(1)}" r="3" fill="${color}"/>` : "";
  return `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="${esc(name)}">${grid}${lim}
    ${changingLimit ? `<path d="${series(changingLimit)}" fill="none" stroke="var(--limit)" stroke-dasharray="4 3"/>` : ""}
    <path d="${series(value)}" fill="none" stroke="${color}" stroke-width="2" stroke-linejoin="round"/>${dot}
    <text x="${PAD.l}" y="${H - 4}" font-size="11" fill="var(--muted)">${esc(T.ago_30)}</text>
    <text x="${W - PAD.r}" y="${H - 4}" font-size="11" text-anchor="end" fill="var(--muted)">${esc(T.now)}</text></svg>`;
}

export function chartSlots(s) {
  const total = Math.max(1, ...s.history.map((p) => Math.max(p.slots_total, p.slots_used)));
  return `<div class="card chart"><h3>${esc(T.chart_slots)}</h3>
    ${lineChart(T.chart_slots, s.history, (p) => p.slots_used, total, null, "var(--chart1)", (v) => String(Math.round(v)), (p) => p.slots_total)}
    <div class="legend"><span><span class="swatch s1"></span>${esc(T.used)}</span><span><span class="swatch sl"></span>${esc(T.total)}</span></div></div>`;
}

export function chartMemory(s) {
  const total = Math.max(1, ...s.history.map((p) => p.memory_total));
  const min = s.history.length ? s.history[s.history.length - 1].min_free_memory : 0;
  return `<div class="card chart"><h3>${esc(T.chart_mem)}</h3>
    ${lineChart(T.chart_mem, s.history, (p) => p.memory_available, total, min, "var(--chart2)", (v) => bytes(v))}
    <div class="legend"><span><span class="swatch s2"></span>${esc(T.available)}</span><span><span class="swatch sl"></span>${esc(T.minimum)}</span></div></div>`;
}

// A screen once the job runs: not while it starts or its image downloads.
export const screenReady = (j) => j.phase !== "starting" && !j.pull_total_bytes;
// The marked first, then the longest running: the server's list as the fleet's.
const byWork = (flags, server) => (a, b) => (flags.has(server + "\0" + b.id) - flags.has(server + "\0" + a.id)) ||
  (a.started_at ?? Infinity) - (b.started_at ?? Infinity);

export function jobsCard(s) {
  const flags = jobFlags();
  const jobs = [...(s.jobs?.jobs || [])].sort(byWork(flags, s.name));
  let out = `<section class="card work-card" id="jobs-card"><h2>${esc(T.running_now)} <span class="muted">${jobs.length}</span></h2>`;
  if (!jobs.length) return out + `<p class="muted">${esc(T.no_jobs)}</p></section>`;
  const byKey = new Map();
  for (const job of jobs) {
    const key = job.concurrency_key ?? "";
    byKey.set(key, (byKey.get(key) || 0) + 1);
  }
  const screens = !(state.web && !state.web_screen);
  out += `<ul class="work-list">`;
  for (const j of jobs) {
    let phase = j.phase === "starting" ? T.starting : j.phase === "running" ? T.running : j.phase;
    if (j.pull_total_bytes) phase += " · " + fmt(T.pull, `${Math.round((100 * (j.pull_done_bytes || 0)) / j.pull_total_bytes)}%`);
    const id = esc(j.id);
    out += `<li>
      <div><strong title="${id}">${esc(jobName(j))}</strong>${flagMark(flags.get(s.name + "\0" + j.id))}
        <details class="work-debug" id="job-detail-${id}">
          <summary>${esc(j.image || T.task_details)}${j.repeat_id ? " · " + esc(T.repeat_tag) : ""}</summary>
          <div class="small muted">${esc([j.id, j.image_id, j.concurrency_key, j.cpu_ms != null ? (j.cpu_ms / 1000).toFixed(1) + " s CPU" : null,
            j.memory_peak_bytes != null ? bytes(j.memory_peak_bytes) : null].filter(Boolean).join(" · "))}</div>
          <button type="button" class="small" data-reuse="${id}" data-repeat="${esc(j.repeat_id ?? "")}">${esc(T.reuse)}</button>
        </details></div>
      <div>${esc(phase)} <span class="small muted">${j.started_at ? esc(span(state.now - j.started_at)) : ""}</span></div>
      <div class="work-actions">
        <button type="button" data-log="${id}">${esc(T.log)}</button>
        ${screens && screenReady(j) ? `<button type="button" data-screen="${id}" data-name="${esc(jobName(j))}">${esc(T.take_control)}</button>` : ""}
        <button type="button" class="danger" data-cancel="${id}" data-name="${esc(jobName(j))}">${esc(T.cancel_job)}</button>
      </div>
    </li>`;
  }
  out += `</ul><details class="work-debug" id="job-groups"><summary>${esc(T.slots_by_key)}</summary>
    <div class="row small keys">${[...byKey].sort((a, b) => b[1] - a[1])
      .map(([key, n]) => `<span class="tag"><span class="mono">${esc(key || T.no_key)}</span> <b>${n}</b>
        <button type="button" class="small danger" data-cancel-key="${esc(key)}">${esc(fmt(T.cancel_key, n))}</button></span>`).join("")}</div></details>`;
  return out + "</section>";
}

export function imagesCard(s) {
  const m = s.metrics || {};
  const images = Object.entries(m.images || {}).sort((a, b) => b[1] - a[1]);
  let out = `<div class="card"><h2>${esc(T.images)}</h2>`;
  if (!images.length) out += `<p class="muted small">${esc(T.no_images)}</p>`;
  else out += `<div class="table-wrap"><table><tbody>${images.map(([image, at]) => `<tr><td class="mono wrap">${esc(image)}</td><td class="muted wrap">${esc(when(at))}</td></tr>`).join("")}</tbody></table></div>`;
  if (m.prepare_failures) out += `<p class="bad small">${esc(fmt(T.prepare_failures, m.prepare_failures))}</p>`;
  return out + `</div>`;
}

export function countsCard(s) {
  const m = s.metrics || {};
  const list = (obj) => {
    const rows = Object.entries(obj || {}).filter(([, n]) => n > 0).sort((a, b) => b[1] - a[1]);
    return rows.length ? `<table><tbody>${rows.map(([k, n]) => `<tr><td class="mono">${esc(k)}</td><td>${esc(n)}</td></tr>`).join("")}</tbody></table>` : `<p class="muted small">${esc(T.no_refusals)}</p>`;
  };
  const avg = (sum, n) => (n ? (sum / n).toFixed(1) : "–");
  return `<div class="card"><h2>${esc(T.refusals)}</h2>${list(m.refusals)}
    <h2>${esc(T.ended)}</h2>${list(m.ended)}
    <p class="muted small">${esc(onWindows(s) ? fmt(T.averages_windows, m.starts ?? 0, avg(m.start_secs, m.starts)) : fmt(T.averages, m.pulls ?? 0, avg(m.pull_secs, m.pulls), m.starts ?? 0, avg(m.start_secs, m.starts)))}</p></div>`;
}

// A server's release (`version` of /health, 0.2.58): marked when it is not
// the monitor's, as a PC's is on the relays' list.
function serverVersion(version) {
  if (!version) return `<span class="warn">${esc(T.server_version_old)}</span>`;
  if (version === state.version) return `<span class="mono">${esc(version)}</span>`;
  return `<span class="mono warn">${esc(version)}</span> <span class="muted small">${esc(fmt(T.server_version_other, state.version))}</span>`;
}

// A server's look at its own host (`GET /v1/diagnostics`, 0.2.61): names
// are the host's text, shown escaped and as data.
function hostLines(d, failed) {
  if (!d && failed) return `<dt>${esc(T.host)}</dt><dd>${esc(T.partial_diag)}</dd>`;
  if (!d || d.supported !== true) return `<dt>${esc(T.host)}</dt><dd class="muted small">${esc(T.host_old)}</dd>`;
  const c = d.cpu || {};
  const top = (c.top || []).map((p) => `${esc(p.name)} <span class="muted">${esc(p.where)} ${esc(String(p.cpu_percent))}%</span>`).join(" · ");
  const ports = (d.listeners || []).map((l) => `${esc(String(l.port))}${l.process ? `/${esc(l.process)}` : ""}`).join(" ");
  const others = (d.containers || {}).others_running || 0;
  return `<dt>${esc(T.host)}</dt><dd class="small">${esc(fmt(T.host_cpu, c.used_cpus, c.cpus, c.jobs_cpus, c.containers_cpus, c.host_cpus))}
      <span class="muted">${esc(fmt(T.host_at, clock(d.collected_at)))}</span></dd>
    ${top ? `<dt>${esc(T.host_top)}</dt><dd class="small mono wrap">${top}</dd>` : ""}
    <dt>${esc(T.host_ports)}</dt><dd class="small mono wrap">${ports || esc(T.host_none)}</dd>
    <dt>${esc(T.host_others)}</dt><dd class="small ${others ? "warn" : ""}">${esc(String(others))}</dd>`;
}

export function serverCard(s) {
  return `<div class="card"><h2>${esc(T.server)}</h2><dl class="kv">
    <dt>${esc(T.url)}</dt><dd class="mono">${esc(s.url)}</dd>
    ${s.fingerprint ? `<dt>${esc(T.fingerprint)}</dt><dd class="mono">${esc(s.fingerprint)}</dd>` : ""}
    <dt>${esc(T.checked)}</dt><dd>${s.checked_at ? esc(clock(s.checked_at)) : "–"}</dd>
    <dt>${esc(T.ok_at)}</dt><dd>${s.ok_at ? esc(clock(s.ok_at)) : "–"}</dd>
    ${s.health ? `<dt>${esc(T.server_version)}</dt><dd>${serverVersion(s.health.version)}</dd>
    <dt>${esc(T.state)}</dt><dd>${esc(`${fmt(T.profile, s.health.machine?.profile ?? "–")} · ${fmt(T.mode, s.health.mode ?? "–")}`)}</dd>
    ${ownLines(s.health)}` : ""}
    ${s.health?.upgrade_failed_at ? `<dt>${esc(T.upgrade)}</dt><dd class="warn small">${esc(fmt(onWindows(s) ? T.upgrade_failed_windows : T.upgrade_failed, clock(s.health.upgrade_failed_at)))}${s.health.upgrade_failed_why ? `<br><span class="mono wrap" id="upgrade-why">${esc(s.health.upgrade_failed_why)}</span>` : ""}</dd>` : ""}
    ${s.health && !onWindows(s) ? hostLines(s.diagnostics, s.diagnostics_failed) : ""}</dl></div>`;
}
// What a server lets the holder of its token do (1.4.0): the images, and on
// a Windows one its restart and its desktop. Read when it opens.
export const PERMITS_SINCE = "1.4.0";
