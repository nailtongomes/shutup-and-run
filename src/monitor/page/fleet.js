// The home page: the filters, a card or a line per server, what needs
// attention, what runs, and `render`, which paints every part from the state.
import { $, ask, bytes, clock, dismiss, esc, fmt, LANG, notify, request, span, stamp, store, when } from "/ui/core.js";
import { notices, renderFleet } from "/page/tasks.js";
import { age, atLeast, call, cleanable, codeTitle, counted, ENDED_READ, endHint, failedHour, flagMark, flash, fresh,
  hourPartial, inOrder, jobFlags, jobName, labelChips, lowRoom, machineProblem, newest, nextStart, onWindows, outcome,
  partialReadings, renderedAdmin, selected, selectionEpoch, serverName, setSelected, setSelectionEpoch, setState,
  setStateReceivedAt, shownName, stale, state, system, SYSTEM_MARKS, systemMark, T, updatable, waiting } from "/page/state.js";
import { bar, chartMemory, chartSlots, countsCard, detail, imagesCard, jobsCard, screenReady, serverCard } from "/page/server.js";
import { renderMoves, repeatsCard } from "/page/repeats.js";
import { renderRelays } from "/page/relays.js";
import { renderKv, renderTemplates, repeatButton, restoreDraft } from "/page/push.js";
import { alerts, DISK_CODE, findingWhere, renderObserve, SEV } from "/page/notices.js";
import { fetchExtra, renderEnded } from "/page/ended.js";
import { updateTrack } from "/page/burst.js";
import { adminCall, renderServerAdmin } from "/page/admin.js";

// The servers updated one at a time (0.3.15, `src/monitor/rollout.rs`).
function renderRollout() {
  const steps = state.updates || [], active = steps.some((u) => waiting(u.phase));
  $("updates").hidden = !steps.length;
  $("updates-stop").textContent = active ? T.rollout_stop : T.close;
  $("updates-stop").disabled = active && !steps.some((u) => ["queued", "emptying"].includes(u.phase));
  const why = { TIMEOUT: T.rollout_timeout, NOT_EMPTY: T.rollout_not_empty, RESUMED: T.rollout_resumed, OLD: T.rollout_old, NOT_BACK: T.restart_not_back };
  $("updates-list").innerHTML = steps.map((u) => {
    const server = state.servers.find((s) => s.name === u.server);
    const running = u.phase === "emptying" ? server?.health?.slots_used : 0;
    const tone = u.phase === "failed" ? "bad" : ["skipped", "left"].includes(u.phase) ? "warn" : ["done", "current"].includes(u.phase) ? "ok" : "";
    return `<li><b>${esc(server ? serverName(server) : u.server)}</b> <span class="${tone}">${esc((u.restart && T["restart_" + u.phase]) || T["rollout_" + u.phase])}</span>
      <span class="small muted">${esc(clock(u.since))}${running ? " · " + esc(fmt(T.rollout_jobs, running)) : ""}${u.target && u.phase === "done" ? " · " + esc(u.target) : ""}</span>
      ${u.why ? `<br><span class="small mono wrap">${esc(why[u.why] || u.hint || u.why)}</span>` : ""}</li>`;
  }).join("");
  const old = active ? [] : state.servers.filter((s) => updatable(s) && !atLeast(s.health.version, newest()));
  $("update-all").hidden = old.length < 2;
  $("update-all").textContent = fmt(T.update_all, old.length);
  $("clean-all").hidden = state.servers.filter(cleanable).length < 2;
}

export async function rollout(names, text, restart = false) {
  if (!(await ask({ text, details: names.length > 1 ? names.map(shownName).join("\n") : undefined, ok: restart ? T.restart_ok : T.rollout_ok, danger: restart, typed: restart ? shownName(names[0]) : undefined }))) return;
  const r = await call("/api/rollout", { names, restart });
  if (r.ok) { flash(T.rollout_started); $("updates").scrollIntoView({ behavior: "smooth", block: "nearest" }); }
  else flash(r.data.error || `HTTP ${r.status}`, "bad");
  setTimeout(refresh, 300);
}

$("update-all").onclick = () => {
  // The idle ones first: none waits for another's jobs without need.
  const old = state.servers.filter((s) => updatable(s) && !atLeast(s.health.version, newest()))
    .sort((a, b) => (a.health.slots_used || 0) - (b.health.slots_used || 0));
  const left = state.servers.filter((s) => s.health?.machine?.profile === "server" && !updatable(s) && !atLeast(s.health.version, newest()));
  rollout(old.map((s) => s.name), [fmt(T.confirm_update_all, old.length, newest()),
    left.length ? fmt(T.update_all_left, left.map(serverName).join(", ")) : ""].filter(Boolean).join(" "));
};
$("updates-stop").onclick = async () => {
  await call("/api/rollout/stop", {});
  refresh();
};

// Every server's cleanup, one after the other: a busy one (before 1.0.0) is
// left and named.
$("clean-all").onclick = async () => {
  const servers = state.servers.filter(cleanable), said = $("clean-all-result");
  if (!(await ask({ text: fmt(T.confirm_clean_all, servers.length), details: servers.map(serverName).join("\n"), ok: T.cleanup, danger: true }))) return;
  $("clean-all").disabled = true;
  let freed = 0, done = 0;
  const busy = [], other = [];
  try {
    for (const [i, server] of servers.entries()) {
      said.textContent = fmt(T.clean_all_going, i + 1, servers.length);
      const r = await adminCall(server, { action: "cleanup" }), answer = r.data.answer;
      if (r.ok && !answer?.errors) { done++; freed += answer?.freed_bytes || 0; }
      else if (answer?.code === "JOBS_RUNNING") busy.push(serverName(server));
      else other.push(serverName(server));
    }
  } finally { $("clean-all").disabled = false; }
  said.textContent = [fmt(T.clean_all_done, done, bytes(freed)), busy.length ? fmt(T.clean_all_busy, busy.join(", ")) : "",
    other.length ? fmt(T.clean_all_other, other.join(", ")) : ""].filter(Boolean).join(" ");
  refresh();
};

export async function refresh() {
  // Nothing changed since the state held: only the time comes (0.3.13).
  const r = await request(`/api/state?lang=${LANG}${state?.tag ? `&since=${state.tag}` : ""}`);
  if (r.ok) {
    if (r.data.same) state.now = r.data.now;
    else { setState(r.data); state.servers = inOrder(state.servers || []); }
    setStateReceivedAt(performance.now()); dismiss("local_down");
  }
  else if (r.status === 0) notify(T.local_down, "bad", { key: "local_down" });
  render();
  if (state) fetchExtra();
}
const searchServer = $("server-search"), filterServer = $("server-filter");
// With a keyboard, the key that goes there (0.3.9).
searchServer.placeholder = T.filter_servers + (matchMedia("(pointer: fine)").matches ? "  ( / )" : "");
searchServer.setAttribute("aria-label", T.filter_servers);
filterServer.setAttribute("aria-label", T.server);
for (const [key, label] of Object.entries({all:T.fleet_all, attention:T.fleet_attention, full:T.fleet_full, idle:T.fleet_idle, paused:T.fleet_paused})) {
  filterServer.add(new Option(label, key));
}
filterServer.add(new Option("Windows", "windows"));
filterServer.add(new Option("Linux", "linux"));
// The filter is kept, like the view; the search is not (0.3.9).
filterServer.value = [...filterServer.options].some((o) => o.value === store.get("monitor.filter")) ? store.get("monitor.filter") : "all";
function filterServers() {
  const query = searchServer.value.toLowerCase().trim();
  const filter = filterServer.value;
  store.set("monitor.filter", filter === "all" ? null : filter);
  let visible = 0;
  const cards = $("servers").querySelectorAll(".server-card");
  for (const el of cards) {
    const button = el.querySelector("[data-select]");
    const matches = filter === "all" || (filter === "paused" ? el.dataset.paused === "true" : filter in SYSTEM_MARKS ? el.dataset.system === filter :
      el.dataset.rank === ({attention:"0", full:"1", idle:"3"})[filter]);
    // A server by its name, or by a job it runs (0.3.9).
    el.hidden = !matches || !(button.dataset.select + " " + button.textContent + " " + el.dataset.jobs + " " + el.dataset.labels).toLowerCase().includes(query);
    if (!el.hidden) visible++;
  }
  $("server-empty").hidden = visible > 0 || !(query || filter !== "all");
  $("server-shown").hidden = !(query || filter !== "all");
  $("server-shown").textContent = fmt(T.servers_shown, visible, cards.length);
}
searchServer.oninput = filterServers;
searchServer.onkeydown = (e) => { if (e.key === "Escape" && searchServer.value) { e.preventDefault(); searchServer.value = ""; filterServers(); } };
// "/" goes to the search, from anywhere but a field or a dialog.
document.addEventListener("keydown", (e) => {
  if (e.key !== "/" || e.ctrlKey || e.metaKey || e.altKey || e.target.closest?.("input, textarea, select, [contenteditable], dialog")) return;
  e.preventDefault();
  searchServer.focus();
  searchServer.select();
});
filterServer.onchange = () => render();

export function serverStatus(server) {
  const h = server.health;
  if (server.code) return { rank: 0, tone: "bad", label: T.codes[server.code] || server.code };
  if (!h) return { rank: 0, tone: "warn", label: T.first };
  if (stale(server)) return { rank: 0, tone: "warn", label: T.stale_data };
  const problem = machineProblem(h.machine);
  if (problem) return { rank: 0, tone: "bad", label: problem };
  if (h.upgrading || h.draining) return { rank: 0, tone: "warn", label: h.upgrading ? T.upgrading : h.draining_until ? fmt(T.draining_until, stamp(h.draining_until)) : T.draining };
  const partial = partialReadings(server);
  if (partial.length) return { rank: 0, tone: "warn", label: partial[0] };
  if (h.slots_free === 0 || h.slots_used >= h.slots_total) return { rank: 1, tone: "warn", label: T.full };
  if (h.slots_used === 0) return { rank: 3, tone: "ok", label: T.idle };
  return { rank: 2, tone: "ok", label: T.accepting };
}

// Cards or one line per server; a phone starts with the list.
const VIEWS = ["cards", "list"];
export let serverView = VIEWS.includes(store.get("monitor.view")) ? store.get("monitor.view")
  : matchMedia("(max-width: 640px)").matches ? "list" : "cards";
export const setServerView = (value) => { serverView = value; };
$("server-view").setAttribute("aria-label", T.view_label);
export function paintView() {
  $("servers").classList.toggle("list", serverView === "list");
  $("server-view").innerHTML = VIEWS.map((v) =>
    `<button type="button" class="small" data-view="${v}" aria-pressed="${serverView === v}">${esc(T["view_" + v])}</button>`).join("");
}
paintView();

function serverItem({ server, tone, label, rank }) {
  const h = server.health;
  const id = esc(server.name);
  const name = esc(serverName(server));
  const chosen = server.name === selected;
  const live = fresh(server);
  const jobs = live ? [...(server.jobs?.jobs || [])].sort((a, b) => (a.started_at ?? Infinity) - (b.started_at ?? Infinity)) : [];
  const names = jobs.map(jobName);
  const work = !live ? "–" : names.length ? names.slice(0, 2).join(", ") + (names.length > 2 ? ` +${names.length - 2}` : "") : T.nothing_running;
  const failed = failedHour(server).length;
  const next = live ? nextStart(server) : null;
  // What needs a person first: failures, room, an update (0.3.9); then times.
  const facts = [
    failed ? `<span class="bad">${hourPartial(server) ? "≥ " : ""}${esc(counted("card_failed", failed))}</span>` : "",
    ...(live ? lowRoom(h.machine || {}) : []).map((text) => `<span class="warn">${esc(text)}</span>`),
    live && h.machine?.profile === "server" && !atLeast(h.version, newest()) ? `<span class="warn" title="${esc(fmt(T.card_update_title, h.version ?? "–", newest()))}">${esc(T.card_update)}</span>` : "",
    jobs[0]?.started_at ? esc(fmt(T.card_longest, span(state.now - jobs[0].started_at))) : "",
    next ? esc(fmt(T.card_next, clock(next))) : "",
  ].filter(Boolean);
  const keys = jobs.flatMap((j) => [j.label, j.job_key]).filter(Boolean).join(" ");
  return `<article class="server-card${chosen ? " selected" : ""}" data-paused="${!!h?.draining}" data-system="${system(server) || ""}" data-rank="${rank}" data-jobs="${esc(keys)}" data-labels="${esc((server.labels || []).join(" "))}">
      <div class="server-card-top">
        <button type="button" class="link server-select" aria-pressed="${chosen}" data-select="${id}" title="${name}">${systemMark(server)}${name}</button>
        <span class="server-health ${tone}" title="${esc(server.detail || label)}"><span class="dot ${tone}" aria-hidden="true"></span>${esc(label)}</span>
      </div>
      <p class="server-slots">${h ? esc(fmt(T.slots_in_use, `${h.slots_used}/${h.slots_total}`)) : "–"}${h ? bar(h.slots_used, h.slots_total, null, tone === "ok" ? "ok" : "warn") : ""}</p>
      <p class="server-work${names.length ? "" : " muted"}" title="${esc(names.join(", "))}">${esc(work)}</p>
      <p class="server-facts small muted">${facts.join(" · ") || "&nbsp;"}</p>
      <div class="label-chips">${labelChips(server, 3)}</div>
    </article>`;
}

function renderServers(servers) {
  const cards = servers.map(server => ({ server, ...serverStatus(server) }));
  let reporting = 0, repeatsReporting = 0;
  const t = { attention: 0, full: 0, idle: 0, used: 0, total: 0, running: 0, failed: 0, failing: 0, partial: false };
  for (const { server, rank } of cards) {
    if (rank === 0) t.attention++;
    if (rank === 1) t.full++;
    if (rank === 3) t.idle++;
    t.failed += failedHour(server).length;
    t.partial ||= hourPartial(server);
    if (!fresh(server) || !Number.isInteger(server.health.slots_total) || !Number.isInteger(server.health.slots_used) || !Number.isInteger(server.health.slots_free)) continue;
    reporting++;
    t.used += server.health.slots_used || 0;
    t.total += server.health.slots_total || 0;
    t.running += server.jobs?.jobs?.length || 0;
    if (server.repeats_failed || (server.health.repeats > 0 && !Array.isArray(server.repeats?.repeats))) continue;
    repeatsReporting++;
    if (!server.health.draining && !server.health.upgrading)
      t.failing += (server.repeats?.repeats || []).filter(r => r.state !== "paused" && r.stats?.consecutive_failures >= 3).length;
  }
  const none = !reporting;
  const partial = (n) => n < servers.length ? fmt(T.coverage_sub, n, servers.length) : "";
  // Each figure is a way in: a filter of the servers, or the list it counts.
  const tiles = [
    [T.server_plural, servers.length, "", "all"],
    [T.fleet_needs, t.attention, "", "attention", t.attention ? "bad" : ""],
    [T.fleet_full, none ? "–" : t.full, "", "full"],
    [T.fleet_idle, none ? "–" : t.idle, "", "idle"],
    [T.slots, none ? "–" : fmt(T.slots_in_use, `${t.used}/${t.total}`), partial(reporting), ""],
    [T.running_now, none ? "–" : t.running, partial(reporting), "work"],
    [T.fleet_failed_hour, (t.partial ? "≥ " : "") + t.failed, t.partial ? T.failures_partial : "", "failures", t.failed ? "bad" : ""],
    [T.fleet_failing, repeatsReporting ? t.failing : "–", partial(repeatsReporting), "automations", t.failing ? "warn" : ""],
  ];
  const filter = filterServer.value;
  $("coverage").hidden = reporting === servers.length;
  $("coverage").textContent = fmt(T.coverage,reporting,servers.length);
  $("fleet-summary").innerHTML = tiles.map(([label, value, sub, to, tone]) => {
    const inner = `<span class="tile-label">${esc(label)}</span><b class="${tone || ""}">${esc(value)}</b>${sub ? `<span class="tile-sub">${esc(sub)}</span>` : ""}`;
    if (!to) return `<div class="fleet-tile">${inner}</div>`;
    const filters = ["all", "attention", "full", "idle"].includes(to);
    return `<button type="button" class="fleet-tile" data-tile="${to}"${filters ? ` aria-pressed="${filter === to}"` : ""}>${inner}</button>`;
  }).join("");
  $("servers").innerHTML = cards.map(serverItem).join("");
  const empty = document.createElement("p");
  empty.id = "server-empty";
  empty.textContent = T.no_match;
  $("servers").append(empty);
  filterServers();
  return cards;
}

// A server that cleans up when asked, from a line about its disk.
export const cleanupButton = (server) => server?.health?.machine?.profile === "server" && !server.stopped
  ? `<button type="button" data-cleanup="${esc(server.name)}">${esc(T.admin_clean)}</button>` : "";
const ATTENTION_TOP = 5;
function renderAttention(cards) {
  // One line per server and cause: a server that stopped answering is not
  // said again by the finding that notices the same code.
  const said = new Set();
  const items = cards.filter(({ server, rank }) => rank === 0 && (server.health || server.code)).map(({ server, label, tone }) => {
    said.add(server.name + "\0" + (server.code || label));
    return [serverName(server), label, tone, label === T.disk_minimum && cleanupButton(server) || `<button type="button" data-select="${esc(server.name)}">${esc(T.open_server)}</button>`, server.failing_since ?? (server.health?.draining ? server.health.draining_since : null)];
  });
  for (const {server} of cards) {
    const codes = server.health?.machine?.maintenance?.findings;
    if (!server.code && !stale(server) && codes?.some(code => !["CLEANUP_BUSY", "CLEANUP_DISABLED"].includes(code))) {
      items.push([serverName(server), T.worker_alert, "warn", `<button type="button" data-maintenance="${esc(server.name)}">${esc(T.admin_checks)}</button>`]);
    }
  }
  const tasks = new Map();
  for (const alert of state.operations?.attention || []) {
    const server = state.servers.find(entry => entry.name === alert.server);
    if (!server || !alert.id || !notices[alert.code]) continue;
    const key = JSON.stringify([alert.server, alert.id]);
    if (!tasks.has(key)) tasks.set(key, { server, alert, reasons: [] });
    if (!tasks.get(key).reasons.includes(notices[alert.code])) tasks.get(key).reasons.push(notices[alert.code]);
  }
  for (const { server, alert, reasons } of tasks.values()) {
    const repeat = server.repeats?.repeats?.find(row => row.id === alert.id);
    const action = repeat?.stats
      ? `<button type="button" data-fleet="${esc(alert.id)}" data-machine="${esc(server.name)}">${esc(T.manage_task)}</button>`
      : `<button type="button" data-select="${esc(server.name)}">${esc(T.open_server)}</button>`;
    items.push([[serverName(server), alert.job_key].filter(Boolean).join(" · "), reasons.join(" · "), "warn", action, alert.since]);
  }
  for (const finding of state.observe?.findings || []) {
    if (finding.acknowledged || finding.severity === "notice") continue;
    const server = finding.server && state.servers.find((entry) => entry.name === finding.server);
    const key = finding.server + "\0" + finding.code;
    if (server && said.has(key)) continue;
    said.add(key);
    items.push([findingWhere(finding), codeTitle(finding.code), SEV[finding.severity], finding.code === DISK_CODE && cleanupButton(server) || `<button type="button" data-open-observation>${esc(T.observe_title)}</button>`, finding.since]);
  }
  const priority = {bad:0, warn:1};
  items.sort((a,b) => (priority[a[2]] ?? 2) - (priority[b[2]] ?? 2) || (a[4] ?? Infinity) - (b[4] ?? Infinity));
  $("attention").hidden = $("attention-link").hidden = !items.length;
  $("attention-count").textContent = items.length;
  const line = ([name, reason, tone, action, since]) =>
    `<li><span><b>${esc(name)}</b> <span class="${tone}">${esc(reason)}${since ? " · " + esc(age(since)) : ""}</span></span>${action}</li>`;
  $("attention-items").innerHTML = items.slice(0, ATTENTION_TOP).map(line).join("");
  const rest = items.slice(ATTENTION_TOP);
  $("attention-more").hidden = !rest.length;
  $("attention-more-label").textContent = fmt(T.attention_all, items.length);
  $("attention-rest").innerHTML = rest.map(line).join("");
}

// What runs on every server that answers, the marked and the longest first.
const WORK_SHOWN = 8;
export let workAll = false;
export const setWorkAll = (value) => { workAll = value; };
function fleetWorkCard(servers) {
  const flags = jobFlags();
  const rows = [];
  let left = 0;
  for (const s of servers) {
    if (!fresh(s)) { left++; continue; }
    for (const j of s.jobs?.jobs || []) rows.push({ s, j, flags: flags.get(s.name + "\0" + j.id) || [] });
  }
  rows.sort((a, b) => (b.flags.length > 0) - (a.flags.length > 0) || (a.j.started_at ?? Infinity) - (b.j.started_at ?? Infinity));
  const screens = !(state.web && !state.web_screen);
  let out = `<section class="card work-card${workAll ? " all" : ""}" id="fleet-work" tabindex="-1"><h2>${esc(T.fleet_work_title)} <span class="muted">${rows.length}</span></h2>`;
  if (left) out += `<p class="small warn">${esc(fmt(T.fleet_left_out, left))}</p>`;
  if (!rows.length) return out + `<p class="muted">${esc(T.fleet_work_empty)}</p></section>`;
  out += `<div class="table-wrap fleet-table"><table class="cards"><thead><tr><th scope="col">${esc(T.server)}</th><th scope="col">${esc(T.col_job)}</th>
    <th scope="col">${esc(T.col_running)}</th><th scope="col">${esc(T.col_usage)}</th><th scope="col">${esc(T.actions)}</th></tr></thead><tbody>`;
  for (const [i, { s, j, flags: f }] of rows.entries()) {
    const id = esc(j.id), srv = esc(s.name);
    let phase = j.phase === "starting" ? T.starting : "";
    if (j.pull_total_bytes) phase = fmt(T.pull, `${Math.round((100 * (j.pull_done_bytes || 0)) / j.pull_total_bytes)}%`);
    out += `<tr class="${[f.length ? "flagged" : "", i >= WORK_SHOWN ? "extra" : ""].join(" ").trim()}">
      <td data-label="${esc(T.server)}"><button type="button" class="link" data-select="${srv}">${esc(serverName(s))}</button></td>
      <td data-label="${esc(T.col_job)}"><div><strong title="${id}">${esc(jobName(j))}</strong>${flagMark(f)}${j.image && j.image !== jobName(j) ? `<div class="small muted mono">${esc(j.image)}</div>` : ""}</div></td>
      <td data-label="${esc(T.col_running)}">${j.started_at ? esc(span(state.now - j.started_at)) : "–"}${phase ? ` <span class="small muted">${esc(phase)}</span>` : ""}</td>
      <td data-label="${esc(T.col_usage)}">${esc([j.cpu_ms != null ? (j.cpu_ms / 1000).toFixed(0) + " s" : "–", bytes(j.memory_peak_bytes)].join(" · "))}</td>
      <td class="actions"><button type="button" class="small" data-log="${id}" data-server="${srv}">${esc(T.log)}</button>
        ${screens && screenReady(j) ? `<button type="button" class="small" data-screen="${id}" data-name="${esc(jobName(j))}" data-server="${srv}">${esc(T.take_control)}</button>` : ""}
        <button type="button" class="small danger" data-cancel="${id}" data-name="${esc(jobName(j))}" data-server="${srv}">${esc(T.cancel_job)}</button></td></tr>`;
  }
  const more = rows.length > WORK_SHOWN
    ? `<p class="work-all"><button type="button" data-work-all="${!workAll}">${esc(workAll ? T.work_fewer : fmt(T.work_all, rows.length))}</button></p>` : "";
  return out + `</tbody></table></div>${more}</section>`;
}

// What failed in the last hour, across the fleet: one line per job and
// way it ended, with the servers it ended so on; the newest first.
const FAILURES_SHOWN = 10;
const SERVERS_NAMED = 3;
function fleetFailuresCard(servers) {
  const groups = new Map();
  let total = 0;
  const partial = servers.some(hourPartial);
  for (const s of servers) for (const j of failedHour(s)) {
    total++;
    const key = jobName(j) + "\0" + outcome(j);
    const g = groups.get(key) || { j, servers: [], count: 0 };
    g.count++;
    if (!g.servers.includes(s)) g.servers.push(s);
    if (j.ended_at > g.j.ended_at) { g.j = j; g.s = s; }
    g.s ||= s;
    groups.set(key, g);
  }
  const rows = [...groups.values()].sort((a, b) => b.j.ended_at - a.j.ended_at);
  let out = `<section class="card work-card" id="fleet-failures" tabindex="-1"><h2>${esc(T.fleet_failures_title)} <span class="${total ? "bad" : "muted"}">${partial ? "≥ " : ""}${total}</span></h2>`;
  if (partial) out += `<p class="small muted">${esc(fmt(T.failures_partial_note, ENDED_READ))}</p>`;
  if (!rows.length) return out + `<p class="muted">${esc(T.fleet_failures_none)}</p></section>`;
  if (rows.length > FAILURES_SHOWN) out += `<p class="small muted">${esc(fmt(T.fleet_failures_more, FAILURES_SHOWN, rows.length))}</p>`;
  out += `<div class="table-wrap"><table class="cards"><thead><tr><th scope="col">${esc(T.col_job)}</th><th scope="col">${esc(T.col_result)}</th>
    <th scope="col">${esc(T.server_plural)}</th><th scope="col">${esc(T.ended_at)}</th><th scope="col">${esc(T.actions)}</th></tr></thead><tbody>`;
  for (const { j, s, servers: on, count } of rows.slice(0, FAILURES_SHOWN)) {
    const names = on.slice(0, SERVERS_NAMED).map((x) => `<button type="button" class="link" data-select="${esc(x.name)}">${esc(serverName(x))}</button>`).join(", ");
    const more = on.length > SERVERS_NAMED ? ` <span class="muted" title="${esc(on.slice(SERVERS_NAMED).map(serverName).join(", "))}">+${on.length - SERVERS_NAMED}</span>` : "";
    out += `<tr><td data-label="${esc(T.col_job)}"><div><strong title="${esc(j.id)}">${esc(jobName(j))}</strong>${count > 1 ? ` <span class="muted">×${count}</span>` : ""}</div></td>
      <td data-label="${esc(T.col_result)}"><div><span class="warn">${esc(outcome(j))}</span>${endHint(j) ? `<div class="small muted">${esc(endHint(j))}</div>` : ""}</div></td>
      <td data-label="${esc(T.server_plural)}" class="wrap"><div>${names}${more}</div></td>
      <td data-label="${esc(T.ended_at)}" title="${esc(when(j.ended_at))}">${esc(age(j.ended_at))}</td>
      <td class="actions"><button type="button" class="small" data-log="${esc(j.id)}" data-server="${esc(s.name)}">${esc(T.log)}</button></td></tr>`;
  }
  return out + `</tbody></table></div></section>`;
}

export function moveTo(element) {
  element.focus({preventScroll: true});
  element.scrollIntoView({block: "start", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth"});
}

// Periodic snapshots rebuild dynamic controls. Restore by identity as
// cards, jobs and alerts may have moved to different positions.
function keepFocus() {
  const active = document.activeElement;
  const region = active?.parentElement?.closest("[id]");
  if (!region) return () => {};
  const attributes = [...active.attributes].filter(attr => attr.name.startsWith("data-"));
  const selector = active.id ? "#" + CSS.escape(active.id) : active.localName
    + attributes.map(({name, value}) => `[${name}="${CSS.escape(value)}"]`).join("");
  if (!active.id && !attributes.length && active.localName !== "summary") return () => {};
  const index = [...region.querySelectorAll(selector)].indexOf(active);
  const caret = [active.selectionStart, active.selectionEnd, active.selectionDirection];
  return () => {
    if (document.activeElement !== document.body) return;
    const next = active.isConnected ? active : active.id ? $(active.id) : $(region.id)?.querySelectorAll(selector)[index];
    if (!next || next.hidden || next.disabled || !next.getClientRects().length) return;
    next.focus({preventScroll: true});
    if (caret[0] != null) next.setSelectionRange(...caret);
  };
}

let renderedServer = null;
// The panel's own update, for the folder of its compose.yml (0.4.8): the
// version it names is changed, and a `latest` is only pulled.
export const panelUpdate = () => `sed -i 's/shutup-and-run-monitor:${state.version}/shutup-and-run-monitor:${state.latest}/' compose.yml && docker compose pull && docker compose up -d`;

// What the person should know once, in a line each (0.4.8): a file that was
// damaged and what stands in its place, and a snapshot that got old.
export function renderNotices() {
  const lines = [];
  // Until an address is saved (1.0.0): it is not to be put aside.
  if (state.no_alerts) lines.push(`<p class="flash warn" id="no-alerts">${esc(T.no_alerts)} <a href="/web#alerts-card">${esc(T.no_alerts_set)}</a></p>`);
  for (const r of state.recovered || []) {
    const key = `monitor.seen.${r.file}`;
    if (store.get(key) === String(r.at)) continue;
    const text = r.file === "monitor.json" ? (r.copy_at ? fmt(T.recovered_copy, stamp(r.at), stamp(r.copy_at)) : fmt(T.recovered_empty, stamp(r.at))) : fmt(T.recovered_links, stamp(r.at));
    lines.push(`<p class="flash warn">${esc(text)} <button type="button" class="small" data-seen="${esc(key)}" data-value="${esc(r.at)}">${esc(T.understood)}</button></p>`);
  }
  if (state.snapshot?.due && !(Number(store.get("monitor.snapshot.later")) > state.now)) {
    const at = state.snapshot.at;
    lines.push(`<p class="flash small">${esc(at ? fmt(T.snapshot_old, Math.floor((state.now - at) / 86400)) : T.snapshot_none)}
      <button type="button" class="small" data-snapshot-now="1">${esc(T.export)}</button>
      <button type="button" class="small" data-seen="monitor.snapshot.later" data-value="${state.now + 7 * 86400}">${esc(T.snapshot_later)}</button></p>`);
  }
  const html = lines.join("");
  if ($("notices").dataset.html !== html) { $("notices").dataset.html = html; $("notices").innerHTML = html; }
}

export function render() {
  if (!state) return;
  const restoreFocus = keepFocus();
  const sc = state.screen;
  $("screen-bar").hidden = !sc;
  renderRollout();
  renderMoves();
  $("monitor-update").hidden = !state.latest;
  if (state.latest) $("monitor-update").innerHTML = `${esc(fmt(state.web ? T.latest_web : T.latest_pc, state.latest, state.version))} <a href="https://github.com/nailtongomes/shutup-and-run/releases/tag/v${esc(state.latest)}" rel="noreferrer" target="_blank">${esc(T.latest_news)}</a>${state.web ? `
    <span class="copy-line"><code>${esc(panelUpdate())}</code> <button type="button" class="small" data-copy-update="1">${esc(T.copy_command)}</button></span>` : ""}`;
  renderNotices();
  $("screen-bar").innerHTML = sc ? `${esc(fmt(T.screen_bar, String(sc.id).slice(0, 12), sc.name))}
    <button type="button" class="small" data-screen-open="1">${esc(T.screen_open)}</button>
    <button type="button" class="small danger" data-screen-close="1">${esc(T.screen_close)}</button>` : "";
  const servers = state.servers || [];
  const server = servers.find(entry => entry.name === selected);
  if (!server && selected != null) {
    setSelected(null);
    store.set("monitor.selected", null);
  }
  const sameServer = renderedServer === selected && renderedAdmin === server?.binding;
  if (!sameServer) {
    renderedServer = selected;
    setSelectionEpoch(selectionEpoch + 1);
    for (const id of ["push-result", "push-track", "push-checks", "env-check-result", "tpl-note", "local-note"]) $(id).replaceChildren();
    for (const id of ["push-send", "push-check", "env-check", "env-check-read"]) $(id).disabled = false;
    $("local-list").value = $("copy-out").value = "";
    $("env-check-read").hidden = true;
    $("push-card").open = false;
    $("push-request").value = "{}";
    $("push-count").value = "1";
    $("required-env").value = "{}";
    $("tpl-list").value = "";
    $("copy-box").hidden = $("cron-box").hidden = true;
    repeatSearch = "";
    repeatButton();
    restoreDraft();
  }
  const cards = renderServers(servers);
  const search = sameServer ? $("repeat-search") : null;
  const detailsOpen = new Set([...document.querySelectorAll("#active-work details[open][id]")].map(el => el.id));
  $("detail").hidden = !servers.length;
  $("detail").innerHTML = server ? detail(server) : `<h2 id="server-heading">${esc(T.choose_server)}</h2>`;
  $("active-work").innerHTML = server ? (server.health ? jobsCard(server) + repeatsCard(server) : "") : fleetWorkCard(servers) + fleetFailuresCard(servers);
  if (search) $("repeat-search")?.replaceWith(search);
  for (const id of detailsOpen) if ($(id)) $(id).open = true;
  const read = !!server?.health;
  $("more-card").hidden = $("ended-card").hidden = $("charts-card").hidden = !read;
  if (read) {
    $("detail-more").innerHTML = `<div class="cols">${onWindows(server) ? "" : imagesCard(server)}${countsCard(server)}${serverCard(server)}</div>`;
    $("monitor-charts").innerHTML = chartSlots(server) + chartMemory(server);
    $("charts-count").textContent = 2;
    const images = Object.keys(server.metrics?.images || {}).length;
    $("more-card").querySelector("[data-t]").textContent = onWindows(server) ? T.machine_details_windows : T.machine_details;
    $("machine-count").textContent = onWindows(server) ? "" : `${images} · ${T.images}`;
    $("images-count").textContent = images;
    renderEnded(server);
  }
  renderServerAdmin(server);
  $("footer").textContent = fmt(T.footer, state.poll_secs, state.file);
  $("push-card").hidden = !server;
  // A Windows server runs scripts: no image to prepare there (0.4.2).
  $("tools-card").hidden = !server || onWindows(server);
  $("push-target").textContent = $("tools-target").textContent = server ? serverName(server) : "";
  $("relays-count").textContent = state.relays?.length || 0;
  $("kv-count").textContent = state.kv?.length || 0;
  renderAttention(cards);
  renderFleet();
  renderKv();
  renderObserve();
  renderRelays();
  filterRepeats();
  renderTemplates();
  updateTrack();
  alerts();
  restoreFocus();
}

export function selectServer(name) {
  if (!state.servers.some(server => server.name === name)) return false;
  setSelected(name);
  store.set("monitor.selected", selected);
  render();
  return true;
}

// Back to the whole fleet, where the work of every server is listed.
export function wholeFleet(to) {
  setSelected(null);
  store.set("monitor.selected", null);
  render();
  if (to && $(to)) moveTo($(to));
}
export function showTile(to) {
  if (["all", "attention", "full", "idle"].includes(to)) {
    filterServer.value = to;
    filterServers();
    render();
  } else if (to === "work" || to === "failures") {
    wholeFleet(to === "work" ? "fleet-work" : "fleet-failures");
  } else if (to === "automations") {
    $("automations-card").open = true;
    moveTo($("automations-card").querySelector("summary"));
  }
}

// ---- templates

export let repeatSearch = "";
function filterRepeats() { for (const row of document.querySelectorAll("[data-repeat-row]")) row.hidden = !row.dataset.search.includes(repeatSearch.toLowerCase().trim()); }
document.addEventListener("input", (event) => { if (event.target.id === "repeat-search") { repeatSearch = event.target.value; filterRepeats(); } });
