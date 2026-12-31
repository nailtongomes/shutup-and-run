import { environmentDelta, editOutcome, readSize, requestDelta, rowMode, shownValue, SHOWN_FIELDS } from "/ui/repeat-env.js";
// shutup-and-run monitor: the page. It talks only to this process
// (/api/...), which talks to the servers. No library, nothing from outside.
import { $, LANG, ask, bytes, clock, dismiss, esc, every, fmt, iso, notify, onUnauthorized, openDialog, pauseFor, pauseSecs, request, span, stamp, store, texts, when } from "/ui/core.js";

const T = texts("monitor");

const field = (name) => $("server-form").elements.namedItem(name);
function download(blob, name) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  document.body.appendChild(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}
// Rows as CSV, for a spreadsheet. A text that starts like a formula gets a
// quote first, so opening the file runs nothing.
function csv(rows, cols) {
  const cell = (v) => {
    if (v == null) return "";
    let t = String(v);
    if (typeof v === "string" && /^[=+\-@\t\r]/.test(t)) t = "'" + t;
    return /[",\r\n;]/.test(t) ? `"${t.replace(/"/g, '""')}"` : t;
  };
  return [cols.join(","), ...rows.map((r) => cols.map((c) => cell(r[c])).join(","))].join("\r\n") + "\r\n";
}
let state = null;
let stateReceivedAt = performance.now();
function stale(s) { return !s.ok_at || !s.health || s.stale || (state.now + (performance.now() - stateReceivedAt) / 1000 - s.ok_at > 45); }
// A link to one server (0.4.3): an agent's answer gives it, `#server=NAME`,
// which a sign-in on the way keeps.
const asked = new URLSearchParams(location.hash.slice(1)).get("server");
if (asked) { store.set("monitor.selected", asked); history.replaceState(null, "", location.pathname + location.search); }
let selected = asked || store.get("monitor.selected");
let editing = null;
const serverName = (server) => server.display_name || server.name;
// The name the cards show, for a server known here by its name.
const shownName = (name) => serverName(state.servers?.find((s) => s.name === name) || { name });
let renderedAdmin = null;
let adminBusy = false;

// Every action is a POST to this process. On the web panel a session that
// ended sends the page to the sign-in.
if (document.querySelector("#web-link")) onUnauthorized(() => location.assign("/login?to=" + encodeURIComponent("/" + location.hash)));
async function call(path, body) {
  const r = await request(path, { method: "POST", body });
  if (r.status === 0) r.data.error = T.local_down;
  return r;
}

// One job's screen at a time, in one tab of its own: taking another job's
// screen reuses that tab, and the monitor ends the connection before.
// A Windows server's desktop (`desktop`, web panel only) has a tab of its own
// per server: several stay open.
async function takeScreen(server, id, el, desktop) {
  const tab = window.open("about:blank", desktop ? "_blank" : "shutup-and-run-screen");
  if (tab) tab.opener = null;
  el.disabled = true;
  const r = desktop ? await call("/api/desktop", { name: server, control: desktop.control }) : await call("/api/screen", { name: server, id });
  el.disabled = false;
  if (r.ok) {
    if (tab) tab.location.href = r.data.url;
    const taken = desktop ? fmt(T.desktop_open, shownName(server)) : fmt(T.screen_taken, String(id).slice(0, 12));
    flash(tab ? taken : fmt(T.screen_popup, r.data.url), tab ? "ok" : "warn");
  } else {
    if (tab) tab.close();
    flash([r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad");
  }
  refresh();
}

// A Windows server (0.2.51): `os` since 0.3.13, only one of them has a desktop.
const onWindows = (s) => s?.health?.machine?.os === "windows" || !!s?.health?.desktop;
// What a server runs on, `null` before its /health said it (0.3.13).
const system = (s) => onWindows(s) ? "windows" : s?.health?.machine?.os || null;
// Its mark beside the name: Windows' four panes, or the penguin.
const SYSTEM_MARKS = {
  windows: '<path d="M1 3.1 6.9 2.3v5.3H1zM7.9 2.1 15 1.1v6.5H7.9zM1 8.6h5.9v5.3L1 13.1zM7.9 8.6H15v6.4l-7.1-1z"/>',
  linux: '<path fill-rule="evenodd" d="M8 .8c-2 0-3.1 1.5-3.1 3.4 0 1.7-.2 2.5-1.2 4-.9 1.3-1.4 2.6-1 3.8L1.4 13c-.6.5-.3 1.3.5 1.5l2.6.7c.6.1 1.1-.1 1.4-.6h4.2c.3.5.8.7 1.4.6l2.6-.7c.8-.2 1.1-1 .5-1.5L13.3 12c.4-1.2-.1-2.5-1-3.8-1-1.5-1.2-2.3-1.2-4C11.1 2.3 10 .8 8 .8zM6.7 3.3a.7.8 0 1 1 0 1.6.7.8 0 0 1 0-1.6zm2.6 0a.7.8 0 1 1 0 1.6.7.8 0 0 1 0-1.6zM8 5.3l1.5.8L8 7.1 6.5 6.1zM8 8c1.7 0 2.7 1.5 2.7 3.2 0 1.3-1 2.2-2.7 2.2s-2.7-.9-2.7-2.2C5.3 9.5 6.3 8 8 8z"/>',
};
function systemMark(s) {
  const os = system(s), name = { windows: "Windows", linux: "Linux" }[os];
  return name ? `<svg class="system" viewBox="0 0 16 16" role="img" aria-label="${name}"><title>${name}</title>${SYSTEM_MARKS[os]}</svg>` : "";
}
// The same, with TightVNC: Windows asks for an administrator, once.
const DESKTOP_LINE = '$env:SHUTUP_AND_RUN_DESKTOP = "1"; irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex';
const WINDOWS_LINE = "irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex";

// Where a server is among the others (0.4.14): Linux first, then Windows,
// each by name, and never by what it is doing. The system each one last said
// is remembered here, so one that does not answer stays where it was.
const SYSTEMS = "monitor.systems";
let systems = {};
try { systems = JSON.parse(store.get(SYSTEMS)) || {}; } catch { /* as if none */ }
const byName = new Intl.Collator(LANG, { numeric: true, sensitivity: "base" }).compare;
function inOrder(servers) {
  const said = Object.fromEntries(servers.map((s) => [s.name, system(s) || systems[s.name]]).filter(([, os]) => os));
  if (JSON.stringify(said) !== JSON.stringify(systems)) store.set(SYSTEMS, JSON.stringify(systems = said));
  const group = (s) => ({ linux: 0, windows: 1 })[said[s.name]] ?? 2;
  return [...servers].sort((a, b) => group(a) - group(b) || byName(serverName(a), serverName(b)) || byName(a.name, b.name));
}

// What a server should run: the newest release when the monitor knows of one
// after its own (`latest`, 0.3.15), else the monitor's own.
const newest = () => state.latest || state.version;

// The servers that can update themselves when asked: a Windows one from
// 0.3.14 on, any other from 0.2.68.
const updatable = (s) => s.health?.machine?.profile === "server" && !s.stopped && !s.code
  && atLeast(s.health.version, onWindows(s) ? "0.3.14" : "0.2.68");
const waiting = (phase) => ["queued", "emptying", "updating"].includes(phase);
const cleanable = (s) => s.health?.machine?.profile === "server" && s.binding && !s.stopped && !s.code;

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

async function rollout(names, text, restart = false) {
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

// An answer to what the person did: a notice in the corner (ui/core.js).
const flash = (text, cls) => notify(text, cls || "ok");

async function refresh() {
  // Nothing changed since the state held: only the time comes (0.3.13).
  const r = await request(`/api/state?lang=${LANG}${state?.tag ? `&since=${state.tag}` : ""}`);
  if (r.ok) {
    if (r.data.same) state.now = r.data.now;
    else { state = r.data; state.servers = inOrder(state.servers || []); }
    stateReceivedAt = performance.now(); dismiss("local_down");
  }
  else if (r.status === 0) notify(T.local_down, "bad", { key: "local_down" });
  render();
  if (state) fetchExtra();
}

function machineProblem(machine = {}) {
  const { shortage, disk_free_bytes, min_free_disk_bytes, memory_available_bytes, min_free_memory_bytes } = machine ?? {};
  if (disk_free_bytes != null && disk_free_bytes < min_free_disk_bytes) return T.disk_minimum;
  if (memory_available_bytes != null && memory_available_bytes < min_free_memory_bytes) return T.memory_minimum;
  return shortage ? fmt(T.shortage, shortage.resource, bytes(shortage.free_bytes), bytes(shortage.needed_bytes)) : "";
}

function partialReadings(s) {
  return [
    (s.repeats_failed || (s.health?.repeats > 0 && !Array.isArray(s.repeats?.repeats))) && T.partial_repeats,
    s.ended_failed && !s.ended_unsupported && T.partial_ended,
    s.diagnostics_failed && T.partial_diag,
  ].filter(Boolean);
}

const age = at => at ? fmt(T.ago_short, span(Math.max(0, state.now - at))) : "–";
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

function serverStatus(server) {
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

// A reading the page may count on: answered, recent, not stopped.
const fresh = (s) => !s.code && !!s.health && !stale(s);
const jobName = (j) => j.label || j.job_key || j.image || j.id;
const HOUR = 3600;
// What failed in the last hour, from the last ENDED_READ ended jobs the
// server gave (`monitor::ENDED_PATH`); partial when all of them ended
// within the hour, as the hour may hold more.
const ENDED_READ = 100;
const failedHour = (s) => (s.ended?.jobs || []).filter((j) => isBad(j) && j.ended_at >= state.now - HOUR);
const hourPartial = (s) => {
  const jobs = s.ended?.jobs || [];
  return jobs.length >= ENDED_READ && jobs.every((j) => j.ended_at >= state.now - HOUR);
};
// A count in words: the key's `_one` form for one, when it has one.
const counted = (key, n, ...rest) => fmt(T[n === 1 && T[key + "_one"] ? key + "_one" : key], n, ...rest);
function nextStart(s) {
  const at = (s.repeats?.repeats || []).filter((r) => r.state !== "paused" && r.next_at > state.now).map((r) => r.next_at);
  return at.length ? Math.min(...at) : null;
}
// Observation's findings about one running job (OBSERVE_JOB_*): its mark.
function jobFlags() {
  const flags = new Map();
  for (const f of state.observe?.findings || []) {
    if (!f.server || !f.job || f.acknowledged || f.severity === "notice") continue;
    const key = f.server + "\0" + f.job;
    flags.set(key, [...(flags.get(key) || []), codeTitle(f.code)]);
  }
  return flags;
}
const flagMark = (titles) => titles?.length
  ? ` <span class="above-usual warn" title="${esc(titles.join(" · "))}">${esc(titles.length === 1 && titles[0] === codeTitle("OBSERVE_JOB_SILENT") ? titles[0] : T.above_usual)}</span>` : "";

// Cards or one line per server; a phone starts with the list.
const VIEWS = ["cards", "list"];
let serverView = VIEWS.includes(store.get("monitor.view")) ? store.get("monitor.view")
  : matchMedia("(max-width: 640px)").matches ? "list" : "cards";
$("server-view").setAttribute("aria-label", T.view_label);
function paintView() {
  $("servers").classList.toggle("list", serverView === "list");
  $("server-view").innerHTML = VIEWS.map((v) =>
    `<button type="button" class="small" data-view="${v}" aria-pressed="${serverView === v}">${esc(T["view_" + v])}</button>`).join("");
}
paintView();

// The machine's readings only where they near its minimum.
function lowRoom(m) {
  const near = (free, min, k) => free != null && min && free >= min && free < 2 * min ? fmt(T[k], bytes(free)) : "";
  return [near(m.disk_free_bytes, m.min_free_disk_bytes, "card_disk_low"), near(m.memory_available_bytes, m.min_free_memory_bytes, "card_ram_low")].filter(Boolean);
}

// A server's labels as chips (0.4.12): first those that let something in, each
// with its colour; dashed when the server does not run them, whatever it says.
const LETS_IN = ["scripts", "sandbox", "apps"];
function labelChips(server, most = Infinity) {
  const all = [...(server.labels || [])].sort((a, b) => LETS_IN.includes(b) - LETS_IN.includes(a));
  const chip = (label) => {
    const known = LETS_IN.includes(label);
    const off = known && server.health && (server.health.quick_scripts !== true || (label === "apps" && !server.health.apps));
    const title = known ? T["label_" + label] + (off ? " " + T.label_off : "") : label;
    return `<span class="label-chip${known ? " " + label : ""}${off ? " off" : ""}" title="${esc(title)}">${esc(label)}</span>`;
  };
  const rest = all.slice(most);
  return all.slice(0, most).map(chip).join("") + (rest.length ? `<span class="label-chip more" title="${esc(rest.join(", "))}">+${rest.length}</span>` : "");
}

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
const cleanupButton = (server) => server?.health?.machine?.profile === "server" && !server.stopped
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
let workAll = false;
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

function moveTo(element) {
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
const panelUpdate = () => `sed -i 's/shutup-and-run-monitor:${state.version}/shutup-and-run-monitor:${state.latest}/' compose.yml && docker compose pull && docker compose up -d`;

// What the person should know once, in a line each (0.4.8): a file that was
// damaged and what stands in its place, and a snapshot that got old.
function renderNotices() {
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
function restoreDraft() {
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

let selectionEpoch = 0;

function render() {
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
    selected = null;
    store.set("monitor.selected", null);
  }
  const sameServer = renderedServer === selected && renderedAdmin === server?.binding;
  if (!sameServer) {
    renderedServer = selected;
    selectionEpoch++;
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

function selectServer(name) {
  if (!state.servers.some(server => server.name === name)) return false;
  selected = name;
  store.set("monitor.selected", selected);
  render();
  return true;
}

// Back to the whole fleet, where the work of every server is listed.
function wholeFleet(to) {
  selected = null;
  store.set("monitor.selected", null);
  render();
  if (to && $(to)) moveTo($(to));
}
function showTile(to) {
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

function openPush() {
  const card = $("push-card");
  if (!selected || card.hidden) return;
  card.open = true;
  moveTo(card.querySelector("summary"));
}

function detail(s) {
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
function openPanel(card, open = true) {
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

// ---- repeats: what the server starts again by itself (0.2.60)

function repeatWait(p) {
  if (!p) return "–";
  if (p.cron) return `${esc(fmt(T.repeat_cron, ""))}<code>${esc(p.cron)}</code><div class="muted">${esc(T.cron_server_clock)}</div>`;
  const day = esc(fmt(T.repeat_every, span(p.after_secs)));
  const gives = p.yield ? `<div class="muted">↺ ${esc(T.repeat_yields)}</div>` : "";
  if (!p.night_hours) return day + gives;
  return `${day}<div class="muted">${esc(fmt(T.repeat_night, span(p.night_after_secs), p.night_hours))}</div>${gives}`;
}
function failingRepeat(repeat) {
  return repeat.state !== "paused" && (repeat.state === "backoff" || repeat.stats?.consecutive_failures > 0 || repeat.failures > 0);
}

function repeatsCard(s) {
  const list = [...(s.repeats?.repeats || [])];
  const stopped = stoppedRepeats(s);
  if (!list.length) return stopped && `<section class="card work-card" id="repeats-card"><h2>${esc(T.repeats_title)}</h2>${stopped}</section>`;
  list.sort((a, b) => Number(failingRepeat(b)) - Number(failingRepeat(a)));
  const turns = [s.repeats.yielding ? fmt(T.repeats_yielding, s.repeats.yielding) : "", s.repeats.lent ? fmt(T.repeats_lent, s.repeats.lent) : ""].filter(Boolean).join(" · ");
  const sched = s.repeats.scheduled || 0;
  const counts = (s.repeats_failed || stale(s) || s.code ? T.stale_data+" · " : "") + `${list.length - sched}/${s.repeats.limit ?? "–"}${sched ? " · " + fmt(T.repeats_scheduled, sched) : ""}`;
  const canMove = state.servers.length > 1;
  let out = `<section class="card work-card" id="repeats-card"><div class="work-heading">
    <h2>${esc(T.repeats_title)} <span class="muted">${esc(counts)}${turns ? " · " + esc(turns) : ""}</span></h2>
    <label class="small">${esc(T.repeat_search)} <input id="repeat-search" type="search" autocomplete="off" value="${esc(repeatSearch)}"></label>
    </div><ul class="work-list">`;
  for (const r of list) {
    const id = esc(r.id);
    const move = moveOf(s.name, r.id);
    const tested = move?.phase === "testing" && move.from === s.name;
    const status = tested ? fmt(T.move_tested_in, shownName(move.to)) : T.repeat_states?.[r.state] || r.state;
    const failed = failingRepeat(r) && !s.health.draining && !s.health.upgrading && !s.repeats_failed && !s.code && !stale(s);
    // Its next start as a time; one already due is said by its state.
    const next = r.next_at > state.now ? clock(r.next_at) : "";
    // Why Start now waits, said on the button (0.3.9).
    const whyNot = s.repeats.yielding === undefined ? T.run_repeat_old : r.state === "paused" ? T.run_repeat_paused
      : ["running", "ended"].includes(r.state) ? T.run_repeat_running : "";
    out += `<li data-repeat-row data-search="${esc([s.name,r.id,r.job_key,r.label,r.image,status,r.repeat?.cron].filter(Boolean).join(" ").toLowerCase())}">
      <div><strong title="${id}">${esc(r.label || r.job_key || r.image || r.id)}</strong>
        <details class="work-debug" id="repeat-detail-${id}"><summary>${esc(r.image || T.task_details)}</summary>
          <div class="small muted">${repeatWait(r.repeat)} · ${esc(T.repeat_runs)} ${esc(r.runs_today ?? "–")}
          ${r.last_ended_at ? " · " + esc(outcome({ reason: r.last_reason, exit_code: r.last_exit_code })) : ""}
          ${r.lent_to ? " · " + esc(String(r.lent_to).slice(0, 12)) : ""}${keepsFiles(r) ? " · " + esc(T.keeps_files) : ""}</div>
          ${r.stats ? `<div class="small muted">${esc(fmt(T.last_outcomes, age(r.stats.last_success), age(r.stats.last_failure)))}</div>` : ""}
          <button type="button" class="small" data-reuse="${esc(r.job || "")}" data-repeat="${id}">${esc(T.reuse)}</button>
        </details></div>
      <div><span class="${failed ? (r.stats?.consecutive_failures >= 3 ? "bad" : "warn") : ""}">${esc(status)}${failed && !r.failures ? " · " + esc(r.stats?.consecutive_failures >= 3 ? T.task_failing : T.recent_failure) : ""}${r.failures ? " · " + esc(fmt(T.repeat_failures, r.failures)) : ""}</span>
      <div class="small muted">${esc(next)}${r.note ? `<span class="work-debug">${next ? " · " : ""}${esc(r.note)}</span>` : ""}</div></div>
      <div class="work-actions">
        ${r.stats ? `<button type="button" data-manage="${id}" title="${esc(T.edit_repeat_title)}">${esc(T.edit)}</button>
        <button type="button" data-pause-repeat="${id}">${esc(r.state === "paused" ? T.task_resume : T.task_pause)}</button>`
    : r.revision !== undefined ? `<button type="button" data-edit-repeat="${id}" title="${esc(T.edit_repeat_title)}">${esc(T.edit)}</button>` : ""}
        ${canMove ? `<button type="button" data-move-repeat="${id}"${move || oldForMove(s) ? ` disabled title="${esc(move ? T.move_why.BUSY : fmt(T.move_why.OLD, serverName(s)))}"` : ""}>${esc(T.move)}</button>` : ""}
        <button type="button" data-run-repeat="${id}" data-name="${esc(r.label || r.job_key || r.image || "")}"${whyNot ? ` disabled title="${esc(whyNot)}"` : ""}>${esc(T.run_repeat)}</button>
        <button type="button" class="danger" data-stop-repeat="${id}" data-name="${esc(r.label || r.job_key || r.image || r.id)}">${esc(T.stop_repeat)}</button>
      </div></li>`;
  }
  return out + "</ul>" + stopped + "</section>";
}

// ---- a repeat to another server (0.4.14, `src/monitor/moves.rs`)

const MOVES_SINCE = "0.4.14";
const LIGHT_IMAGE = "ghcr.io/nailtongomes/shutup-and-run-python";
const oldForMove = (s) => s.health?.machine?.profile !== "server" || !atLeast(s.health.version, MOVES_SINCE);
const moveEnded = (m) => ["done", "failed", "back"].includes(m.phase);
// The move that has this repeat, here or as its copy, until it ends.
const moveOf = (server, id) => (state.moves || []).find((m) => !moveEnded(m)
  && ((m.from === server && m.repeat === id) || (m.to === server && m.copy === id)));

// Why this server cannot take it, from what the last readings say; the
// server itself has the last word.
function moveBlock(from, r, to) {
  if (!to.health || to.code || to.stopped || stale(to)) return T.move_off;
  if (to.health.machine?.profile !== "server") return T.move_not_server;
  if (!atLeast(to.health.version, MOVES_SINCE)) return fmt(T.move_old, to.health.version ?? "–");
  if (onWindows(from) !== onWindows(to) && !String(r.image).startsWith(LIGHT_IMAGE + ":") && r.image !== LIGHT_IMAGE) return T.move_other_system;
  const there = to.repeats?.repeats || [];
  if (keepsFiles(r) && !to.health.robot_files) return T.move_no_files;
  if (r.job_key && there.some((x) => x.job_key === r.job_key)) return T.move_name_taken;
  if (!r.repeat?.cron && to.repeats?.limit != null && there.filter((x) => !x.repeat?.cron).length >= to.repeats.limit) return fmt(T.move_full, to.repeats.limit);
  return "";
}

// A repeat whose robot keeps files on this server (1.1.0).
const keepsFiles = (r) => r.files === true;
let moving = null;
function openMove(name, id) {
  const from = state.servers.find((s) => s.name === name);
  const r = from?.repeats?.repeats.find((x) => x.id === id);
  if (!r) return;
  moving = { from, r };
  $("move-title").textContent = fmt(T.move_title, r.label || r.job_key || r.image || r.id);
  $("move-from").textContent = fmt(T.move_from, serverName(from));
  $("move-to").innerHTML = `<legend>${esc(T.move_to)}</legend>` + state.servers.filter((s) => s.name !== name).map((s) => {
    const why = moveBlock(from, r, s), h = s.health;
    const room = why || [fmt(T.slots_in_use, `${h.slots_used}/${h.slots_total}`), h.draining ? T.move_there_paused : ""].filter(Boolean).join(" · ");
    return `<label class="choice${why ? " muted" : ""}"><input type="radio" name="to" value="${esc(s.name)}" required${why ? " disabled" : ""}>
      <span>${systemMark(s)}${esc(serverName(s))} <span class="label-chips">${labelChips(s)}</span> <span class="small muted">${esc(room)}</span></span></label>`;
  }).join("");
  $("move-run").hidden = !r.active;
  $("move-paused").hidden = r.state !== "paused";
  $("move-form").reset();
  $("move-prepare").hidden = true;
  // A robot with files moves with them, for good (1.2.0).
  const [test, forGood] = $("move-form").elements.how;
  test.disabled = keepsFiles(r);
  (keepsFiles(r) ? forGood : test).checked = true;
  note("move-note", keepsFiles(r) ? fmt(T.move_files_note, serverName(from)) : "");
  openDialog($("move-dialog"));
}
$("move-form").onsubmit = async (e) => {
  e.preventDefault();
  const form = new FormData($("move-form")), at = moving;
  const to = state.servers.find((s) => s.name === form.get("to"));
  if (!at || !to) return;
  $("move-go").disabled = true;
  note("move-note", T.move_asking);
  const r = await call("/api/repeats/move", { name: at.from.name, id: at.r.id, binding: at.from.binding, to: to.name, to_binding: to.binding,
    test: form.get("how") === "test", cancel: at.r.active === true && form.get("run") === "cancel" });
  $("move-go").disabled = false;
  if (moving !== at) return;
  if (r.ok) {
    $("move-dialog").close();
    flash(T.move_started);
    await refresh();
    $("moves").scrollIntoView({ block: "nearest" });
    return;
  }
  const why = r.data.why, words = T.move_why[why];
  note("move-note", words ? fmt(words, ["OLD", "HERE", "GONE", "FILES_SHARED", "FILES_BIG", "FILES_MANY"].includes(why) ? shownName(why === "OLD" ? r.data.error : at.from.name) : serverName(to))
    + (["REFUSED", "UNKNOWN", "HERE"].includes(why) ? " " + r.data.error : "") : r.data.error || `HTTP ${r.status}`, "bad");
  if (why === "NOT_ALLOWED" && atLeast(to.health?.version, PERMITS_SINCE)) {
    // 1.4.0: let in from here, and the move asked again.
    const entry = permitFor(String(at.r.image), onWindows(to));
    $("move-prepare").hidden = false;
    $("move-prepare").textContent = fmt(T.move_let, entry, serverName(to));
    $("move-prepare").onclick = async () => {
      $("move-prepare").hidden = true;
      const no = await setPermits(to.name, { add: [entry] });
      if (moving !== at) return;
      if (no) note("move-note", no.text, "bad"); else $("move-form").requestSubmit($("move-go"));
    };
    return;
  }
  $("move-prepare").hidden = why !== "NO_IMAGE" || onWindows(to);
  $("move-prepare").textContent = fmt(T.move_prepare, serverName(to));
  $("move-prepare").onclick = async () => {
    const p = await call("/api/images/pull", { name: to.name, image: at.r.image });
    $("move-prepare").hidden = true;
    note("move-note", p.ok ? fmt(T.move_preparing, serverName(to)) : p.data.error || `HTTP ${p.status}`, p.ok ? "ok" : "bad");
  };
};
$("move-cancel").addEventListener("click", () => $("move-dialog").close());
$("move-dialog").onclose = () => { moving = null; };

function renderMoves() {
  const moves = state.moves || [];
  $("moves").hidden = !moves.length;
  $("moves-list").innerHTML = moves.map((m) => {
    const from = shownName(m.from), to = shownName(m.to), key = `data-of="${esc(m.from)}" data-move="${esc(m.repeat)}"`;
    const tone = m.phase === "failed" ? "bad" : m.phase === "done" ? "ok" : m.trouble_since ? "warn" : "";
    const button = (act, words, cls = "") => `<button type="button" class="small ${cls}" ${key} data-act="${act}">${esc(words)}</button>`;
    const buttons = m.phase === "testing" ? button("back", fmt(T.move_back, from), "primary") + button("keep", fmt(T.move_keep, to))
      : moveEnded(m) ? button("close", T.close) : ["pausing", "waiting", "copying", "starting"].includes(m.phase) ? button("back", T.move_give_up) : "";
    return `<li><b>${esc(m.name)}</b> ${esc(from)} → ${esc(to)} · <span class="${tone}">${esc(fmt(T.move_phase[m.phase] || m.phase, m.phase === "back" || m.phase === "failed" ? from : to))}</span>
      <span class="small muted">${esc(clock(m.since))}</span>
      ${m.why ? `<br><span class="small">${esc(fmt(T.move_ended[m.why] || m.why, from, to))}</span>` : ""}
      ${m.trouble_since ? `<br><span class="small warn">${esc(fmt(T.move_trouble, span(state.now - m.trouble_since)))} <span class="mono">${esc(m.trouble || "")}</span></span>` : ""}
      ${m.files && m.phase === "done" ? `<br><span class="small">${esc(fmt(T.move_files_done, from))}${m.left_behind ? ` ${esc(fmt(T.move_left_behind, m.left_behind))}` : ""}</span>` : ""}
      ${m.was_paused && ["done", "testing"].includes(m.phase) ? `<br><span class="small">${esc(T.move_stays_paused)}</span>` : ""}
      <span class="row">${buttons}</span></li>`;
  }).join("");
}
async function moveAct(from, id, act) {
  const m = (state.moves || []).find((x) => x.from === from && x.repeat === id);
  if (!m) return;
  const names = [m.name, shownName(m.from), shownName(m.to)];
  if (act === "keep" && !(await ask({ text: fmt(T.confirm_move_keep, ...names), ok: fmt(T.move_keep, names[2]), danger: true }))) return;
  if (act === "back" && m.phase === "testing" && !(await ask({ text: fmt(T.confirm_move_back, ...names), ok: fmt(T.move_back, names[1]) }))) return;
  const r = await call("/api/repeats/move/act", { name: from, id, act });
  if (!r.ok) flash(T.move_why[r.data.why] ? fmt(T.move_why[r.data.why], names[1]) : r.data.error || `HTTP ${r.status}`, "warn");
  await refresh();
}

// The servers where the same repeat is on: resuming this one runs it twice.
function onElsewhere(name, r) {
  const pair = moveOf(name, r.id);
  return state.servers.filter((s) => s.name !== name && (s.repeats?.repeats || []).some((x) => x.state !== "paused"
    && ((r.job_key && x.job_key === r.job_key) || (pair && (x.id === pair.copy || x.id === pair.repeat))))).map(serverName).join(", ");
}

// ---- reuse: a job's request back in the push form

function findJob(s, id, repeat) {
  const all = [...((s.jobs && s.jobs.jobs) || []), ...((s.ended && s.ended.jobs) || []), ...((extra[s.name] && extra[s.name].jobs) || [])];
  const job = all.find((j) => j.id === id) || {};
  const r = ((s.repeats && s.repeats.repeats) || []).find((x) => x.id === repeat) || {};
  return { job, r };
}
async function reuse(id, repeat) {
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
async function makeAgain(server, id) {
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
function stoppedRepeats(s) {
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
function repeatButton() {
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
const CRON_DAY = new Intl.DateTimeFormat(LANG === "pt" ? "pt-BR" : "en", { weekday: "short", day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit", timeZone: "UTC" });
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

function tile(label, value, sub, extra, cls) {
  return `<div class="tile"><div class="label">${esc(label)}</div><div class="value ${cls || ""}">${esc(value)}</div><div class="sub">${esc(sub || "")}</div>${extra || ""}</div>`;
}

// A bar drawn by hand: a share of the whole, and the minimum as a tick.
function bar(part, whole, min, cls) {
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

function chartSlots(s) {
  const total = Math.max(1, ...s.history.map((p) => Math.max(p.slots_total, p.slots_used)));
  return `<div class="card chart"><h3>${esc(T.chart_slots)}</h3>
    ${lineChart(T.chart_slots, s.history, (p) => p.slots_used, total, null, "var(--chart1)", (v) => String(Math.round(v)), (p) => p.slots_total)}
    <div class="legend"><span><span class="swatch s1"></span>${esc(T.used)}</span><span><span class="swatch sl"></span>${esc(T.total)}</span></div></div>`;
}

function chartMemory(s) {
  const total = Math.max(1, ...s.history.map((p) => p.memory_total));
  const min = s.history.length ? s.history[s.history.length - 1].min_free_memory : 0;
  return `<div class="card chart"><h3>${esc(T.chart_mem)}</h3>
    ${lineChart(T.chart_mem, s.history, (p) => p.memory_available, total, min, "var(--chart2)", (v) => bytes(v))}
    <div class="legend"><span><span class="swatch s2"></span>${esc(T.available)}</span><span><span class="swatch sl"></span>${esc(T.minimum)}</span></div></div>`;
}

// A screen once the job runs: not while it starts or its image downloads.
const screenReady = (j) => j.phase !== "starting" && !j.pull_total_bytes;
// The marked first, then the longest running: the server's list as the fleet's.
const byWork = (flags, server) => (a, b) => (flags.has(server + "\0" + b.id) - flags.has(server + "\0" + a.id)) ||
  (a.started_at ?? Infinity) - (b.started_at ?? Infinity);

function jobsCard(s) {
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

// ---- ended jobs: the polled 20, or more on request; filtered here

const resultOf = j => j.reason === "launcher_kill" ? "cancelled" :
  j.reason === "exited" && j.exit_code === 0 && !j.oom_killed ? "ok" : "failed";
const isBad = j => resultOf(j) === "failed";
// 0.3.0: what an ending means and the next step, for one that went wrong.
function endHint(j) {
  if (j.oom_killed) return T.end_hint_oom;
  if (j.reason === "exited") return j.exit_code ? fmt(T.end_hint_exit, j.exit_code) : "";
  return T["end_hint_" + j.reason] || "";
}
const outcome = (j) => [j.reason ?? "–", j.oom_killed ? "OOM" : null, j.exit_code != null ? `${T.exit} ${j.exit_code}` : null].filter(Boolean).join(" · ");
const PERIODS = ["all", "h1", "today", "h24"];
const endedPrefs = {
  failed: store.get("monitor.ended.failed") === "1", limit: Number(store.get("monitor.ended.limit")) || 20, search: "",
  period: PERIODS.includes(store.get("monitor.ended.period")) ? store.get("monitor.ended.period") : "all", reason: "", image: "",
  short: store.get("monitor.ended.short") === "1",
};
// 0.3.11: a run under a minute found nothing to do, or its container did not
// start: out of the list until the person asks for them.
const SHORT_SECS = 60;
const isShort = (j) => (j.duration_secs ?? 0) < SHORT_SECS;
if (![20, 100, 500].includes(endedPrefs.limit)) endedPrefs.limit = 20;

// A server of 0.2.67 or later lists up to 2000 ended jobs; before, 500.
function atLeast(version, min) {
  if (!version) return false;
  const a = String(version).split(".").map(Number), b = min.split(".").map(Number);
  for (let i = 0; i < 3; i++) if ((a[i] || 0) !== (b[i] || 0)) return (a[i] || 0) > (b[i] || 0);
  return true;
}
const endedMost = (s) => (atLeast(s.health && s.health.version, "0.2.67") ? 2000 : 500);

// Sorting by a column, the person's click: none, then up, then down.
const sorts = { ended: { col: "", dir: 1 } };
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
const extra = {};
const fetching = {};
function endedNeed(name) {
  let need = name === selected && endedPrefs.limit > 20 ? endedPrefs.limit : 0;
  if (track && track.server === name && trackOpen()) need = Math.max(need, Math.min(500, track.jobs.length + 50));
  return need;
}
async function fetchExtra() {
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

function renderEnded(s) {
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
async function endedCsv(button) {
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

function endedChanged() {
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
const showShort = (on) => { endedPrefs.short = $("ended-short").checked = on; endedChanged(); };
$("ended-short").addEventListener("change", (e) => showShort(e.target.checked));
$("ended-search").addEventListener("input", (e) => { endedPrefs.search = e.target.value; endedChanged(); });
$("ended-limit").addEventListener("change", (e) => { endedPrefs.limit = Number(e.target.value) || 20; endedChanged(); });
$("ended-period").addEventListener("change", (e) => { endedPrefs.period = PERIODS.includes(e.target.value) ? e.target.value : "all"; endedChanged(); });
$("ended-reason").addEventListener("change", (e) => { endedPrefs.reason = e.target.value; endedChanged(); });
$("ended-image").addEventListener("change", (e) => { endedPrefs.image = e.target.value; endedChanged(); });

function imagesCard(s) {
  const m = s.metrics || {};
  const images = Object.entries(m.images || {}).sort((a, b) => b[1] - a[1]);
  let out = `<div class="card"><h2>${esc(T.images)}</h2>`;
  if (!images.length) out += `<p class="muted small">${esc(T.no_images)}</p>`;
  else out += `<div class="table-wrap"><table><tbody>${images.map(([image, at]) => `<tr><td class="mono wrap">${esc(image)}</td><td class="muted wrap">${esc(when(at))}</td></tr>`).join("")}</tbody></table></div>`;
  if (m.prepare_failures) out += `<p class="bad small">${esc(fmt(T.prepare_failures, m.prepare_failures))}</p>`;
  return out + `</div>`;
}

function countsCard(s) {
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

function serverCard(s) {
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

// ---- actions

document.addEventListener("click", async (event) => {
  const el = event.target.closest("button");
  if (!el) return;
  const d = el.dataset;
  if (d.select) {
    if (selectServer(d.select)) moveTo($("detail"));
  } else if (d.pushServer) {
    if (selectServer(d.pushServer)) openPush();
  } else if (d.view) {
    serverView = d.view;
    store.set("monitor.view", serverView);
    paintView();
  } else if (d.tile) {
    showTile(d.tile);
  } else if (d.workAll) {
    workAll = d.workAll === "true";
    render();
    if (!workAll) moveTo($("fleet-work"));
  } else if (d.wholeFleet !== undefined) {
    wholeFleet("fleet-work");
  } else if (d.maintenance && selectServer(d.maintenance)) {
    openPanel("server-admin-card");
    moveTo($("server-admin-card").querySelector("summary"));
    await runServerAdmin("checks");
  } else if (d.capacity && selectServer(d.capacity)) {
    openPanel("server-admin-card");
    moveTo($("server-admin-card").querySelector("summary"));
    await runServerAdmin("capacity");
  } else if (d.cleanup && selectServer(d.cleanup)) {
    // From a line about its disk (0.3.15): its panel, and the same question.
    openPanel("server-admin-card");
    moveTo($("server-admin-card").querySelector("summary"));
    await runServerAdmin("cleanup");
  } else if (d.panel) {
    const open = !$(d.panel).open;
    openPanel(d.panel, open);
    if (open) $(d.panel).scrollIntoView({ behavior: "smooth", block: "nearest" });
  } else if (d.openObservation !== undefined) {
    $("observe-card").open = true;
    moveTo($("observe-card").querySelector("summary"));
  } else if (d.fleet) {
    await manageTask(d.machine, d.fleet);
  } else if (d.cancel) {
    const server = d.server || selected;
    // Its name and short id, never the 64 characters (0.3.9).
    const job = d.name && d.name !== d.cancel ? d.name : String(d.cancel).slice(0, 12);
    if (!(await ask({ text: fmt(T.confirm_cancel, job, String(d.cancel).slice(0, 12), shownName(server)), ok: T.do_cancel, cancel: T.keep, danger: true }))) return;
    el.disabled = true;
    const r = await call("/api/cancel", { name: server, id: d.cancel });
    flash(r.ok ? fmt(T.cancelled, job) : [r.data.error, r.data.hint].filter(Boolean).join(" — "), r.ok ? "ok" : "bad");
    setTimeout(refresh, 1500);
  } else if (d.stopRepeat) {
    const server = selected;
    // Whether it can be made again from here is said before it is stopped.
    const sent = await call("/api/reuse", { name: server, ids: [d.stopRepeat] });
    const text = fmt(T.confirm_stop_repeat, d.name, String(d.stopRepeat).slice(0, 12), shownName(server)) + " " + (sent.ok && sent.data.found ? T.stop_repeat_kept : T.stop_repeat_lost);
    if (!(await ask({ text, ok: T.stop_repeat, cancel: T.keep, danger: true, typed: d.name }))) return;
    el.disabled = true;
    const r = await call("/api/repeats/stop", { name: server, id: d.stopRepeat });
    // A transport failure does not mean DELETE failed. Only read back state.
    const check = await call("/api/repeats/check", { name: server, id: d.stopRepeat });
    const confirmed = check.ok && check.data.repeat_removed === true && check.data.job_ended === true;
    const message = confirmed ? T.repeat_confirmed : check.ok && check.data.repeat_removed === true ? T.repeat_removed_only : T.repeat_unknown;
    flash(message + (!r.ok ? confirmed ? ` [${r.data.request_id || r.status}]` : ` ${r.data.error || ""}` : ""), confirmed ? "ok" : "warn");
    el.disabled = false;
    setTimeout(refresh, 1500);
  } else if (d.again) {
    await makeAgain(selected, d.again);
  } else if (d.recover) {
    recoverFrom(d.recover);
  } else if (d.manage) {
    await manageTask(selected,d.manage);
  } else if (d.moveRepeat) {
    openMove(selected, d.moveRepeat);
  } else if (d.move) {
    await moveAct(d.of, d.move, d.act);
  } else if (d.pauseRepeat) {
    await pauseRepeat(selected, d.pauseRepeat);
  } else if (d.copyUpdate) {
    try { await navigator.clipboard.writeText(panelUpdate()); flash(T.env_copied); } catch { flash(panelUpdate(), "warn"); }
  } else if (d.seen) {
    store.set(d.seen, d.value);
    renderNotices();
  } else if (d.snapshotNow) {
    $("export").click();
  } else if (d.editRepeat) {
    await openRepeatEnvironment(selected, d.editRepeat);
  } else if (d.runRepeat) {
    const server = selected;
    const name = d.name || String(d.runRepeat).slice(0, 12);
    if (!(await ask({ text: fmt(T.confirm_run_repeat, name, String(d.runRepeat).slice(0, 12), shownName(server)), ok: T.run_repeat, cancel: T.keep }))) return;
    el.disabled = true;
    const r = await call("/api/repeats/run", { name: server, id: d.runRepeat });
    const answer = (r.data && r.data.answer) || {};
    const done = r.ok && r.data.ok;
    flash(done ? fmt(T.repeat_run, name) : [answer.error || r.data.error, r.data.hint].filter(Boolean).join(" — "), done ? "ok" : "bad");
    setTimeout(refresh, 1500);
  } else if (d.reuse !== undefined) {
    reuse(d.reuse, d.repeat);
  } else if (d.screen) {
    const server = d.server || selected;
    if (!(await ask({ text: fmt(T.confirm_screen, d.name && d.name !== d.screen ? d.name : String(d.screen).slice(0, 12), shownName(server)), ok: T.take_control }))) return;
    takeScreen(server, d.screen, el);
  } else if (d.permits) {
    openPermits(d.permits);
  } else if (d.files) {
    openFiles(d.files);
  } else if (d.scripts) {
    openScripts(d.scripts);
  } else if (d.scriptRun !== undefined) {
    scriptForm(scripts.list[Number(d.scriptRun)]?.image);
  } else if (d.scriptUndo !== undefined) {
    const { server, list, visit } = scripts;
    const script = list[Number(d.scriptUndo)];
    if (!script || !(await ask({ text: fmt(T.confirm_script_undo, script.name, shownName(server)), ok: T.scripts_undo }))) return;
    el.disabled = true;
    const r = await call("/api/scripts/undo", { name: server, image: script.image });
    if (r.ok && r.data.ok) flash(fmt(T.scripts_undone, script.name));
    else flash([r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad");
    el.disabled = false;
    if (visit === scripts.visit) readScripts(visit);
  } else if (d.scriptSaved) {
    const saved = state.templates.find((t) => t.name === d.scriptSaved);
    if (saved) scriptForm(saved.request.image, saved);
  } else if (d.scriptDelete) {
    if (!(await ask({ text: fmt(T.confirm_script_delete, d.scriptDelete), ok: T.scripts_delete, danger: true }))) return;
    const r = await call("/api/templates/remove", { name: d.scriptDelete });
    if (!r.ok) flash(r.data.error, "bad");
    await refresh();
    paintSaved();
  } else if (d.desktop) {
    const control = d.desktop === "control";
    if (control && !(await ask({ text: fmt(T.confirm_desktop, shownName(selected)), ok: T.desktop_control }))) return;
    takeScreen(selected, null, el, { control });
  } else if (d.desktopEnd) {
    if (!(await ask({ text: T.confirm_desktop_end, ok: T.desktop_end }))) return;
    const r = await call("/api/desktop/close", { id: Number(d.desktopEnd) });
    // Closed meanwhile is closed too.
    if (r.ok || r.status === 404) flash(T.desktop_ended); else flash(r.data.error, "bad");
    refresh();
  } else if (d.screenOpen && state && state.screen) {
    takeScreen(state.screen.name, state.screen.id, el);
  } else if (d.screenClose) {
    await call("/api/screen/close", {});
    flash(T.screen_closed, "ok");
    refresh();
  } else if (d.retry) {
    const r = await call("/api/servers/retry", { name: d.retry });
    if (!r.ok) flash(r.data.error, "bad");
    setTimeout(refresh, 1500);
  } else if (d.remove) {
    if (!(await ask({ text: fmt(T.confirm_remove, shownName(d.remove)), ok: T.do_remove, danger: true, typed: shownName(d.remove) }))) return;
    const r = await call("/api/servers/remove", { name: d.remove });
    flash(r.ok ? "" : r.data.error, "bad");
    pausedLinks(r);
    refresh();
  } else if (d.log) {
    openLog(d.log, d.server);
  } else if (d.newRun !== undefined) {
    newRun();
  } else if (d.add !== undefined) {
    openForm(null);
  } else if (d.restore !== undefined) {
    $("import").click();
  } else if (d.cancelKey !== undefined) {
    const s = state.servers.find((x) => x.name === selected);
    const ids = ((s && s.jobs && s.jobs.jobs) || []).filter((j) => (j.concurrency_key ?? "") === d.cancelKey).map((j) => j.id);
    cancelMany(selected, ids, `concurrency_key ${d.cancelKey || T.no_key}`);
  } else if (d.cancelBurst !== undefined) {
    if (track) cancelMany(track.server, track.jobs.filter((j) => j.state === "waiting" || j.state === "running").map((j) => j.id), track.label);
  } else if (d.csv === "ended") {
    endedCsv(el);
  } else if (d.csv) {
    csvOut(d.csv);
  } else if (d.sort) {
    const [which, col] = d.sort.split(":");
    const s = sorts[which];
    if (s.col !== col) { s.col = col; s.dir = 1; } else if (s.dir > 0) s.dir = -1; else s.col = "";
    render();
  } else if (d.endedShort !== undefined) {
    showShort(true);
    $("ended-short").focus();
  } else if (d.find !== undefined) {
    endedPrefs.search = d.find; $("ended-search").value = d.find; endedChanged();
  } else if (d.fixImage) {
    $("image-name").value = d.fixImage;
    openPanel("tools-card");
    $("tools-card").scrollIntoView({ behavior: "smooth", block: "nearest" });
    $("image-pull").click();
  } else if (d.drain) {
    const draining = d.drain === "true";
    const server = d.machine || selected;
    // 0.4.8: a pause that ends by itself, on a server that knows how.
    const timed = draining && state.servers.find((s) => s.name === server)?.health?.draining_until !== undefined;
    const answer = await ask({ text: fmt(draining ? T.confirm_pause : T.confirm_resume, server), ok: draining ? T.pause : T.resume, choices: timed ? pauseFor() : undefined });
    if (!answer) return;
    const secs = timed ? pauseSecs(answer) : null;
    const r = await call("/api/drain", { name: server, draining, ...(secs ? { for_secs: secs } : {}) });
    flash(r.ok ? secs ? fmt(T.paused_until_ok, server, stamp(state.now + secs)) : fmt(draining ? T.paused_ok : T.resumed_ok, server) : [r.data.error, r.data.hint].filter(Boolean).join(" — "), r.ok ? "ok" : "bad");
    setTimeout(refresh, 800);
  } else if (d.restart) {
    // 0.4.1: the machine, when it empties; the same list as the updates.
    const used = state.servers.find((s) => s.name === selected)?.health?.slots_used || 0;
    return rollout([selected], fmt(T.confirm_restart, shownName(selected)) + (used ? "\n\n" + fmt(T.confirm_restart_busy, used) : ""), true);
  } else if (d.upgrade) {
    // 0.2.68: the server updates itself, on an idle machine only.
    const server = state.servers.find((s) => s.name === selected);
    const windows = onWindows(server), name = shownName(selected);
    // 0.3.15: a busy one is paused, waited for, updated and resumed.
    if (updatable(server) && server.health.slots_used > 0) return rollout([selected], fmt(T.confirm_when_empty, name, server.health.slots_used));
    if (!(await ask({ text: fmt(T.confirm_upgrade, name), ok: T.upgrade }))) return;
    el.disabled = true;
    const r = await call("/api/upgrade", { name: selected });
    const a = r.data.answer || {};
    if (r.ok && a.started) flash(fmt(T.upgrade_started, selected, a.version, a.latest));
    else if (r.ok) flash(fmt(T.upgrade_current, selected, a.latest));
    // A Windows server before 0.3.14 updates at the machine: its line, to copy.
    else if (windows && (a.code === "UPGRADE_UNAVAILABLE" || r.data.status === 404)) {
      if (await ask({ text: fmt(T.upgrade_windows, name), details: WINDOWS_LINE, ok: T.upgrade_windows_copy })) {
        try { await navigator.clipboard.writeText(WINDOWS_LINE); flash(T.upgrade_windows_copied); } catch (_) { flash(WINDOWS_LINE, "warn"); }
      }
    }
    // A server before 0.2.68 has no such route.
    else if ([404, 405, 501].includes(r.data.status)) flash(fmt(T.upgrade_old, selected), "warn");
    else if (a.code === "JOBS_RUNNING") { el.disabled = false; return rollout([selected], fmt(T.confirm_when_empty, name, a.running)); }
    else flash([a.error || (r.data.error !== "null" && r.data.error) || `HTTP ${r.data.status}`, r.data.hint].filter(Boolean).join(" — "), "bad");
    el.disabled = false;
    setTimeout(refresh, 800);
  } else if (d.kvRemove) {
    if (!(await ask({ text: fmt(T.kv_confirm_remove, d.kvRemove), ok: T.do_remove, danger: true }))) return;
    const r = await call("/api/kv/remove", { name: d.kvRemove });
    if (!r.ok) flash(r.data.error, "bad");
    refresh();
  } else if (d.share) {
    openSnap(d.share);
  } else if (d.edit) {
    openForm(state.servers.find((s) => s.name === d.edit));
  }
});

function openForm(server) {
  editing = server || null;
  const form = $("server-form");
  form.reset();
  $("form-title").textContent = server ? fmt(T.edit_title, server.name) : T.add_title;
  field("name").value = server ? server.name : "";
  field("name").readOnly = !!server;
  $("display-name-field").hidden = !server;
  field("display_name").value = server?.display_name || "";
  field("display_name").placeholder = server?.name || "";
  field("url").value = server ? server.url : "";
  // Only a panel starts small scripts (0.4.10).
  $("labels-field").hidden = !state.web;
  field("labels").value = (server?.labels || []).join(", ");
  field("fingerprint").value = server ? server.fingerprint : "";
  field("token").required = !server;
  $("token-note").textContent = server ? T.token_keep : T.token_new;
  $("form-error").hidden = true;
  openDialog($("form-dialog"));
}

$("server-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = event.target;
  const r = await call("/api/servers", {
    name: field("name").value, url: field("url").value, token: field("token").value, fingerprint: field("fingerprint").value,
    ...(editing ? { display_name: field("display_name").value } : {}),
    ...(state.web ? { labels: field("labels").value.split(",").map((l) => l.trim()).filter(Boolean) } : {}),
  });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("token").value = "";
  $("form-dialog").close();
  selected = field("name").value.trim(); store.set("monitor.selected", selected);
  pausedLinks(r);
  setTimeout(refresh, 800);
});

// The web panel's client links that a save or a removal paused (0.2.58).
function pausedLinks(r) {
  const paused = r.ok ? r.data.links_paused || [] : [];
  if (paused.length) notify(fmt(T.links_paused, paused.join(", ")), "warn");
}

$("read-fp").addEventListener("click", async () => {
  const form = $("server-form");
  const r = await call("/api/fingerprint", { url: field("url").value });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("fingerprint").value = r.data.fingerprint;
  $("form-error").textContent = fmt(T.fp_read, r.data.fingerprint);
  $("form-error").className = "warn small";
  $("form-error").hidden = false;
});

$("form-cancel").addEventListener("click", () => { $("server-form").token.value = ""; $("form-dialog").close(); });
$("add").addEventListener("click", () => openForm(null));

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
function openSnap(server) {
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
function recoverFrom(copy) {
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
  selected = store.get("monitor.selected") || selected;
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
async function cancelMany(server, ids, label) {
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
function newRun() {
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

let track = null;
const trackOpen = () => !!track && track.jobs.some((j) => j.state === "waiting" || j.state === "running");
function updateTrack() {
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
function median(sorted) {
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

function csvOut(which) {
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

// ---- templates

let repeatSearch = "";
function filterRepeats() { for (const row of document.querySelectorAll("[data-repeat-row]")) row.hidden = !row.dataset.search.includes(repeatSearch.toLowerCase().trim()); }
document.addEventListener("input", (event) => { if (event.target.id === "repeat-search") { repeatSearch = event.target.value; filterRepeats(); } });
let templateNames = "";
function requiredEnv() { return JSON.parse($("required-env").value || "{}"); }
function renderTemplates() {
  const names = JSON.stringify((state.templates || []).map((t) => t.name));
  if (names === templateNames) return;
  templateNames = names;
  const list = $("tpl-list");
  const keep = list.value;
  list.innerHTML = `<option value="">${esc(T.tpl_pick)}</option>` + (state.templates || []).map((t) => `<option>${esc(t.name)}</option>`).join("");
  list.value = (state.templates || []).some((t) => t.name === keep) ? keep : "";
}

function note(id, text, cls) { const el = $(id); el.className = "small " + (cls || "muted"); el.textContent = text; }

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

// ---- a Windows server's own scripts (0.3.16)

const isScript = (t) => typeof t.request?.image === "string" && t.request.image.startsWith("local:");
const scriptServers = () => (state.servers || []).filter((s) => s.health?.local_scripts);
let scripts = { server: null, list: [], image: null, saved: null, visit: 0, last: {} };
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
const OWN_FOLDER = "monitor.scripts_folder";
/** A Windows folder that fits in quotes in any terminal, or null (src/local.rs). */
function ownFolder(text) {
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

async function openScripts(server) {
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
async function readScripts(visit) {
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
const refusal = (said, status) => [said.error && said.error !== "null" ? said.error : `HTTP ${said.status || status}`, said.hint].filter(Boolean).join(" — ");
/** One file of a server, to this computer: it passes through the monitor. */
async function takeFile(path, body, file, say) {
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

// ---- the folders a server keeps for its robots (1.1.0, `src/monitor/robot_files.rs`)

const FILES_SEND_MAX = 100 * 1024 ** 2;
const FILES_UNDO_DAYS = 7;
const filesNear = (f) => !!f?.limit_bytes && f.used_bytes >= f.limit_bytes * 0.9;
// `robot` null is the shared folder; `path` the folders opened below it.
let robotFiles = { server: null, visit: 0, folders: null, robot: undefined, path: [], entries: [] };
const filesWho = () => robotFiles.robot === null ? { shared: true } : { robot: robotFiles.robot };
const filesPath = (name) => [...robotFiles.path, ...(name ? [name] : [])].join("/");
/** What a call says, only while the dialog is where it was asked from. */
function filesSay() {
  const visit = robotFiles.visit;
  return (text, tone) => { if (visit === robotFiles.visit) note("files-msg", text, tone); };
}
async function openFiles(server) {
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
// What a server lets the holder of its token do (1.4.0): the images, and on
// a Windows one its restart and its desktop. Read when it opens.
const PERMITS_SINCE = "1.4.0";
let permits = null;
async function openPermits(server) {
  const s = state.servers.find((x) => x.name === server);
  if (!s) return;
  const at = permits = { server, windows: onWindows(s), now: null };
  $("permits-title").textContent = fmt(T.permits_title, serverName(s));
  $("permits-now").hidden = $("permits-old").hidden = true;
  $("permits-add").reset();
  $("permits-old-line").textContent = `shutup-and-run config set allowlist ${at.windows ? "https://scripts.example.com/rpa/" : "ghcr.io/you/worker"} --apply`;
  note("permits-msg", "…");
  openDialog($("permits-dialog"));
  const r = await call("/api/permissions", { name: server });
  if (permits !== at) return;
  if (r.ok && r.data.ok) { note("permits-msg", ""); return paintPermits(r.data.answer); }
  // A server before it has no such route.
  if (r.data?.status === 404 && !r.data.answer?.code) { note("permits-msg", ""); $("permits-old").hidden = false; }
  else note("permits-msg", refusal(r.data, r.status), "bad");
}
function paintPermits(now) {
  permits.now = now;
  const { server, windows } = permits;
  $("permits-now").hidden = false;
  $("permits-images").textContent = windows ? T.permits_scripts : T.permits_images;
  $("permits-lead").textContent = [windows ? T.permits_lead_windows : T.permits_lead, now.quick_scripts ? T.permits_quick : ""].filter(Boolean).join(" ");
  $("permits-list").innerHTML = now.allowlist.map((entry) => `<li class="row"><span class="mono">${esc(entry)}</span>
    <button type="button" class="small" data-permit-out="${esc(entry)}" aria-label="${esc(fmt(T.permits_out_of, entry))}">${esc(T.remove)}</button></li>`).join("") || `<li class="muted">${esc(T.permits_none)}</li>`;
  $("permits-new").textContent = windows ? T.permits_new_windows : T.permits_new;
  const field = $("permits-add").elements.entry;
  field.placeholder = windows ? "https://scripts.example.com/rpa/" : "ghcr.io/you/worker";
  // The other servers of the same system that know how.
  const ticked = new Set([...$("permits-also").querySelectorAll("input:checked")].map((el) => el.value));
  const others = inOrder(state.servers.filter((s) => s.name !== server && s.health?.machine?.profile === "server"
    && onWindows(s) === windows && atLeast(s.health.version, PERMITS_SINCE)));
  $("permits-also").innerHTML = others.length ? `<span class="small">${esc(T.permits_also)}</span>` + others.map((s) =>
    `<label class="choice"><input type="checkbox" name="also" value="${esc(s.name)}"${ticked.has(s.name) ? " checked" : ""}> <span>${systemMark(s)}${esc(serverName(s))}</span></label>`).join("") : "";
  $("permits-machine").hidden = !windows;
  if (!windows) return;
  $("permits-restart").checked = now.remote_restart;
  $("permits-desktop").checked = now.desktop_view;
  $("permits-desktop-on").hidden = !now.desktop_prepared;
  $("permits-vnc").hidden = now.desktop_prepared;
  $("permits-line").value = DESKTOP_LINE;
  const without = inOrder(state.servers.filter((s) => s.name !== server && s.health?.desktop_prepared === false)).map(serverName);
  $("permits-others").textContent = without.length ? fmt(T.permits_others, without.join(", ")) : "";
}
/** One change on one server; what it said when it was refused, else null. */
async function setPermits(server, change) {
  const r = await call("/api/permissions/set", { name: server, ...change });
  if (r.ok && r.data.ok) { if (permits?.server === server) paintPermits(r.data.answer); return null; }
  return { code: r.data?.answer?.code, repeats: r.data?.answer?.repeats || [], apps: r.data?.answer?.apps || [], text: refusal(r.data, r.status) };
}
$("permits-add").addEventListener("submit", async (event) => {
  event.preventDefault();
  const at = permits, field = $("permits-add").elements.entry, entry = field.value.trim();
  const names = [at.server, ...[...$("permits-also").querySelectorAll("input:checked")].map((el) => el.value)];
  const button = $("permits-add").querySelector("button");
  button.disabled = true;
  const wrong = [];
  for (const name of names) {
    const no = await setPermits(name, { add: [entry] });
    if (no) wrong.push(`${shownName(name)}: ${no.text}`);
  }
  button.disabled = false;
  if (permits !== at) return;
  if (!wrong.length) $("permits-add").reset();
  if (!wrong.length) for (const el of $("permits-also").querySelectorAll("input")) el.checked = false;
  note("permits-msg", wrong.length ? wrong.join(" · ") : names.length > 1 ? fmt(T.permits_let_many, entry, names.length) : fmt(T.permits_let_one, entry), wrong.length ? "bad" : "ok");
});
$("permits-list").addEventListener("click", async (event) => {
  const entry = event.target.closest("[data-permit-out]")?.dataset.permitOut, at = permits;
  if (!entry) return;
  if (!(await ask({ text: fmt(T.confirm_permits_out, entry, shownName(at.server)), ok: T.remove, danger: true }))) return;
  let no = await setPermits(at.server, { remove: [entry] });
  if (no?.code === "PERMISSION_IN_USE") {
    const rows = state.servers.find((s) => s.name === at.server)?.repeats?.repeats || [];
    const named = no.repeats.map((x) => rows.find((r) => r.id === x.id)?.label || x.job_key || x.image);
    if (!(await ask({ text: fmt(T.confirm_permits_used, entry), details: [...named, ...no.apps.map((a) => `${T.apps_link}: ${a.name}`)].join("\n"), ok: T.permits_out_anyway, danger: true }))) return;
    no = await setPermits(at.server, { remove: [entry], force: true });
  }
  if (permits === at) note("permits-msg", no ? no.text : fmt(T.permits_out, entry), no ? "bad" : "ok");
});
for (const [id, key] of [["permits-restart", "remote_restart"], ["permits-desktop", "desktop_view"]]) {
  $(id).addEventListener("change", async () => {
    const at = permits, on = $(id).checked;
    if (key === "desktop_view" && on && !(await ask({ text: fmt(T.confirm_permits_desktop, shownName(at.server)), ok: T.permits_turn_on }))) { $(id).checked = false; return; }
    const no = await setPermits(at.server, { [key]: on });
    if (permits !== at) return;
    if (no) $(id).checked = !on;
    note("permits-msg", no ? no.text : T.permits_saved, no ? "bad" : "ok");
    refresh();
  });
}
$("permits-line-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText(DESKTOP_LINE); note("permits-msg", T.env_copied, "ok"); } catch (_) { $("permits-line").select(); }
});
$("permits-close").addEventListener("click", () => $("permits-dialog").close());
$("permits-dialog").addEventListener("close", () => { permits = null; });
/** What lets this image in: its repository, or the script's own address. */
const permitFor = (image, windows) => windows ? image.split("#")[0] : image.split("@")[0].replace(/:[^:/]+$/, "");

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
function paintSaved() {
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
function scriptForm(image, saved) {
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

// ---- values

let kvNames = "";
function renderKv() {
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

const KV_REF = /\{\{\s*kv\.([A-Za-z0-9_.-]+)\s*\}\}/g;
function shaped(value, i, run) {
  if (typeof value === "string") return value.replace(KV_REF, (_, n) => "REPLACE_ME_" + n).split("{i}").join(i).split("{run}").join(run);
  if (Array.isArray(value)) return value.map((v) => shaped(v, i, run));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, shaped(v, i, run)]));
  return value;
}
// {run} as the monitor makes it: the UTC time, 20261130-142205.
const runNow = () => new Date().toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");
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

// ---- alerts: the browser's own notifications, when the person turns them on

let alertWas = null;
let endedSeen = {};
function alertsOn() { return store.get("monitor.notify") === "1" && "Notification" in window && Notification.permission === "granted"; }
function paintNotify() { $("notify").textContent = alertsOn() ? T.notify_on : T.notify_off; }
$("notify").addEventListener("click", async () => {
  if (alertsOn()) { store.set("monitor.notify", "0"); paintNotify(); return; }
  if (!("Notification" in window)) { flash(T.notify_denied, "bad"); return; }
  const permission = await Notification.requestPermission();
  if (permission !== "granted") { flash(T.notify_denied, "bad"); return; }
  store.set("monitor.notify", "1"); paintNotify();
});

function alertOf(s) {
  if (s.code) return T.codes[s.code] || s.code;
  const m = (s.health && s.health.machine) || {};
  if (m.min_free_disk_bytes && m.disk_free_bytes < 2 * m.min_free_disk_bytes) return T.alert_disk;
  return "";
}
function alerts() {
  const now = Object.fromEntries((state.servers || []).map((s) => [s.name, alertOf(s)]));
  if (alertWas && alertsOn()) {
    for (const s of state.servers || []) {
      const was = alertWas[s.name] || "";
      if (now[s.name] && now[s.name] !== was) {
        try { new Notification(`${s.name}: ${now[s.name]}`, { body: s.hint || s.detail || "", tag: "monitor-" + s.name }); } catch (_) { /* not shown */ }
      }
    }
  }
  alertWas = now;
  // A job that ended badly since the last reading, once each.
  for (const s of state.servers || []) {
    if (!s.ended) continue;
    const jobs = s.ended.jobs || [];
    const was = endedSeen[s.name];
    if (was && alertsOn()) {
      const fresh = jobs.filter((j) => !was.has(j.id) && isBad(j));
      if (fresh.length) {
        const j = fresh[0];
        const more = fresh.length > 1 ? " · " + fmt(T.alert_more, fresh.length - 1) : "";
        try {
          const note = new Notification(`${s.name}: ${fmt(T.alert_failed, j.job_key || String(j.id).slice(0, 12), outcome(j))}`, { body: more.slice(3), tag: "monitor-failed-" + s.name });
          note.onclick = () => { window.focus(); if (selectServer(s.name)) openLog(j.id, s.name); note.close(); };
        } catch (_) { /* not shown */ }
      }
    }
    endedSeen[s.name] = new Set(jobs.map((j) => j.id));
  }
}

// ---- what the monitor noticed (src/observe.rs): advice, never an action

const DISK_CODE = "OBSERVE_DISK_RUNNING_OUT";
const SEV = { critical: "bad", warning: "warn", notice: "muted" };
function evidenceText(e) {
  if (!e || typeof e !== "object") return "";
  return Object.entries(e).filter(([, v]) => v != null).map(([k, v]) => {
    const text = typeof v === "object" ? Object.entries(v).map(([a, b]) => `${a} ${b}`).join(", ")
      : /_bytes(_|$)/.test(k) ? bytes(v) : /_secs(_|$)/.test(k) || k === "failing_since" ? (k === "failing_since" ? iso(v) : span(v)) : String(v);
    return `${k.replace(/_/g, " ")}: ${text}`;
  }).join(" · ");
}
// The names a server's diagnostics found (`detail`): the host's text.
function detailText(d) {
  if (!d || typeof d !== "object") return "";
  return Object.entries(d).filter(([, v]) => v != null && !(Array.isArray(v) && !v.length))
    .map(([k, v]) => `${k}: ${Array.isArray(v) ? v.join(" ") : String(v)}`).join(" · ");
}
const codeTitle = (code) => (T.observe_codes || {})[code] || T.codes[code] || code;
function findingWhere(f) {
  const place = f.server ? f.server : f.relay ? `${T.observe_relay} ${f.relay}` : T.observe_panel;
  const job = f.job ? ` · ${T.observe_job} ${String(f.job).slice(0, 12)}` : "";
  return place + (f.family ? ` · ${f.family}` : "") + job;
}
function renderObserve() {
  const o = state.observe || {};
  const list = o.findings || [];
  const open = list.filter((f) => !f.acknowledged);
  const count = (sev) => open.filter((f) => f.severity === sev).length;
  const parts = [["critical", T.sev_critical], ["warning", T.sev_warning], ["notice", T.sev_notice]]
    .filter(([sev]) => count(sev)).map(([sev, label]) => `<span class="${SEV[sev]}">${esc(label)}: ${esc(count(sev))}</span>`);
  $("observe-sum").innerHTML = parts.length ? parts.join(" · ") : `<span class="ok">${esc(T.observe_none)}</span>`;
  const learning = Object.entries(o.learning_until || {}).filter(([, until]) => until > state.now)
    .map(([name, until]) => fmt(T.observe_learning, name, iso(until)));
  const rows = list.map((f) => `<tr class="${f.acknowledged ? "muted" : ""}">
      <td data-label="${esc(T.observe_severity)}"><div><span class="dot ${SEV[f.severity] || ""}"></span> ${esc(T["sev_" + f.severity] || f.severity)}</div></td>
      <td class="wrap" data-label="${esc(T.observe_what)}"><div><strong>${esc(codeTitle(f.code))}</strong><br><span class="mono small muted">${esc(f.code)}</span></div></td>
      <td class="mono small" data-label="${esc(T.observe_where)}"><div>${esc(findingWhere(f))}</div></td>
      <td class="small" data-label="${esc(T.observe_when)}"><div>${esc(fmt(T.observe_since, span(Math.max(0, state.now - f.since))))}</div></td>
      <td class="small wrap evidence"><div>${esc(evidenceText(f.evidence))}${detailText(f.detail) ? `<br><span class="mono" title="${esc(T.observe_names)}">${esc(detailText(f.detail))}</span>` : ""}<br><span class="muted">${esc(f.hint || "")}</span></div></td>
      <td class="actions">${f.code === DISK_CODE ? cleanupButton(state.servers.find((s) => s.name === f.server)) : ""}${f.acknowledged ? `<span class="small muted">${esc(T.observe_acked)}</span>` : f.ackable === false ? "" : `<button type="button" class="small" data-ack="${esc(f.key)}">${esc(T.observe_ack)}</button>`}</td></tr>`).join("");
  // 0.3.0: a server's open findings at once, but a critical one.
  const bulk = {};
  for (const f of open) if (f.server && f.severity !== "critical" && f.ackable !== false) bulk[f.server] = (bulk[f.server] || 0) + 1;
  const bulkRow = Object.entries(bulk).filter(([, n]) => n > 1)
    .map(([name, n]) => `<button type="button" class="small" data-ack-server="${esc(name)}" data-n="${n}">${esc(fmt(T.observe_ack_server, name, n))}</button>`).join(" ");
  $("observe-list").innerHTML = (bulkRow ? `<p class="row">${bulkRow}</p>` : "") + (list.length ? `<div class="table-wrap"><table class="cards"><thead><tr><th>${esc(T.observe_severity)}</th><th>${esc(T.observe_what)}</th>
    <th>${esc(T.observe_where)}</th><th>${esc(T.observe_when)}</th><th>${esc(T.observe_evidence)}</th><th scope="col">${esc(T.actions)}</th></tr></thead><tbody>${rows}</tbody></table></div>` : "")
    + learning.map((l) => `<p class="muted small">${esc(l)}</p>`).join("")
    + `<p class="muted small">${esc(T.observe_limits)}</p>`;
  observeAlerts(open);
}
// A browser notice for each finding that is not a notice, once.
let observeSeen = null;
function observeAlerts(open) {
  const keys = new Set(open.filter((f) => f.severity !== "notice").map((f) => f.key));
  if (observeSeen && alertsOn()) {
    for (const f of open.filter((x) => keys.has(x.key) && !observeSeen.has(x.key))) {
      try { new Notification(`${findingWhere(f)}: ${codeTitle(f.code)}`, { body: f.hint || "", tag: "monitor-observe-" + f.key }); } catch (_) { /* not shown */ }
    }
  }
  observeSeen = keys;
}
document.addEventListener("click", async (event) => {
  const el = event.target.closest("button[data-ack-server]");
  if (!el) return;
  const name = el.dataset.ackServer;
  if (!(await ask({ text: fmt(T.observe_confirm_ack_server, el.dataset.n, name), ok: T.observe_ack }))) return;
  const r = await call("/api/observe/ack-server", { server: name });
  if (!r.ok) flash(r.data.error, "bad");
  refresh();
});
document.addEventListener("click", async (event) => {
  const el = event.target.closest("button[data-ack]");
  if (!el) return;
  const f = ((state.observe || {}).findings || []).find((x) => x.key === el.dataset.ack);
  if (!f || !(await ask({ text: fmt(T.observe_confirm_ack, codeTitle(f.code), findingWhere(f)), ok: T.observe_ack }))) return;
  const r = await call("/api/observe/ack", { key: f.key });
  if (!r.ok) flash(r.data.error, "bad");
  refresh();
});

// ---- a job's log

let logFor = null;
let logTimer = null;
let logBusy = false;
let logRaw = "";
// The job the log's window shows, as its server answered it (Copy for AI).
let logJob = null;
// A line that looks like an error, in English or Portuguese. Only a mark.
const ERR_LINE = /\b(errors?|erros?|fail(ed|ure|s)?|falh(a|as|ou)|exception|traceback|panic(ked)?|fatal|critical|denied|refused|killed)\b/i;
function paintLog() {
  const pre = $("log-text");
  const q = $("log-filter").value.trim().toLowerCase();
  const lines = logRaw ? logRaw.replace(/\n$/, "").split("\n") : [];
  const shown = q ? lines.filter((l) => l.toLowerCase().includes(q)) : lines;
  const errors = lines.filter((l) => ERR_LINE.test(l)).length;
  pre.innerHTML = !lines.length ? esc(T.log_empty) : shown.map((l) => (ERR_LINE.test(l) ? `<span class="err">${esc(l)}</span>` : esc(l))).join("\n") || "–";
  $("log-count").textContent = [q ? fmt(T.log_shown, shown.length, lines.length) : "", errors ? fmt(T.log_errors, errors) : ""].filter(Boolean).join(" · ");
  $("log-first-error").disabled = !errors;
}
function stopLive() { clearInterval(logTimer); logTimer = null; }
// quiet: the same job again, keeping the view; it follows the end only
// when the person was already there.
async function openLog(id, server, quiet) {
  if (quiet && logBusy) return;
  logFor = { name: server || selected, id };
  const pre = $("log-text");
  if (!quiet) {
    $("log-title").textContent = id;
    $("log-meta").textContent = "…";
    $("log-filter").value = "";
    $("log-count").textContent = "";
    $("log-screen").hidden = true;
    logRaw = "";
    logJob = null;
    pre.textContent = "";
    openDialog($("log-dialog"));
  }
  const atEnd = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 40;
  logBusy = true;
  const r = await call("/api/log", logFor);
  logBusy = false;
  if (!r.ok) { $("log-meta").textContent = [r.data.status, r.data.error, r.data.hint].filter(Boolean).join(" — "); $("log-screen").hidden = true; stopLive(); $("log-live").checked = false; return; }
  const job = r.data.answer || {};
  const running = job.status === "running";
  let meta = fmt(T.log_meta, logFor.name, [job.reason || (running ? T.running : job.status), job.exit_code != null ? `${T.exit} ${job.exit_code}` : null].filter(Boolean).join(" · "));
  const hint = running ? "" : endHint(job);
  if (hint) meta += " — " + hint;
  if (!running && $("log-live").checked) { $("log-live").checked = false; stopLive(); meta += " · " + T.log_ended_now; }
  $("log-live").disabled = !running;
  // Take control from the log, as from the job's row (0.3.0).
  $("log-screen").hidden = !running || !!(state && state.web && !state.web_screen);
  $("log-meta").textContent = meta + (job.image_id ? ` | ${job.image_id}` : "");
  logRaw = job.logs || "";
  logJob = { ...job, server: logFor.name };
  paintLog();
  if (!quiet || atEnd) pre.scrollTop = pre.scrollHeight;
}
$("log-live").addEventListener("change", () => {
  stopLive();
  if (!$("log-live").checked || !logFor) return;
  logTimer = setInterval(() => {
    if (document.hidden) return;
    if ($("log-dialog").open && logFor) openLog(logFor.id, logFor.name, true); else stopLive();
  }, 5000);
  openLog(logFor.id, logFor.name, true);
});
$("log-dialog").addEventListener("close", () => { stopLive(); $("log-live").checked = false; });
$("log-refresh").addEventListener("click", () => logFor && openLog(logFor.id, logFor.name, true));
$("log-screen").addEventListener("click", async (e) => {
  if (!logFor) return;
  const { id, name } = logFor;
  const el = e.currentTarget;
  if (!(await ask({ text: fmt(T.confirm_screen, String(id).slice(0, 12), name), ok: T.take_control }))) return;
  takeScreen(name, id, el);
});
$("log-close").addEventListener("click", () => $("log-dialog").close());
$("log-filter").addEventListener("input", paintLog);
$("log-first-error").addEventListener("click", () => {
  const first = $("log-text").querySelector(".err");
  if (!first) return;
  first.scrollIntoView({ block: "center" });
  first.classList.add("hit");
  setTimeout(() => first.classList.remove("hit"), 1500);
});
$("log-copy").addEventListener("click", async () => {
  const pre = $("log-text");
  try { await navigator.clipboard.writeText(logRaw); } catch (_) {
    const range = document.createRange(); range.selectNodeContents(pre);
    const sel = window.getSelection(); sel.removeAllRanges(); sel.addRange(range);
    return;
  }
  $("log-copy").textContent = T.log_copied;
  setTimeout(() => { $("log-copy").textContent = T.log_copy; }, 1500);
});
// 0.3.10: what an AI needs to say why, in one paste: how it ended, the next
// step, and the end of the log.
const AI_LINES = 100, AI_CHARS = 12000;
function aiText(job, raw) {
  const running = job.status === "running";
  const failed = !running && !(job.reason === "exited" && job.exit_code === 0 && !job.oom_killed) && job.reason !== "launcher_kill";
  const lines = raw.replace(/\n$/, "").split("\n").slice(-AI_LINES);
  while (lines.length > 1 && lines.join("\n").length > AI_CHARS) lines.shift();
  const facts = fmt(T.log_ai_facts, job.server, [job.id, job.job_key].filter(Boolean).join(" · "), job.image || "–", running ? T.running : outcome(job));
  return [failed ? T.log_ai_failed : T.log_ai_other, "", facts, running ? "" : endHint(job), "", fmt(T.log_ai_lines, lines.length), "-----", lines.join("\n"), "-----"]
    .filter((part, i, all) => part || all[i - 1]).join("\n");
}
$("log-ai").addEventListener("click", async () => {
  if (!logJob) return;
  const text = aiText(logJob, logRaw);
  try { await navigator.clipboard.writeText(text); } catch (_) {
    // Not allowed to copy: the box has it, selected.
    const pre = $("log-text"); pre.textContent = text;
    window.getSelection().selectAllChildren(pre);
    return;
  }
  $("log-ai").textContent = T.log_copied;
  setTimeout(() => { $("log-ai").textContent = T.log_ai; }, 1500);
});
$("log-ai").title = T.log_ai_title;
$("log-download").addEventListener("click", () => {
  if (!logFor) return;
  download(new Blob([logRaw], { type: "text/plain" }), `shutup-and-run-${logFor.id}.log`);
});

// ---- start

$("add").textContent = T.add;
$("export").textContent = T.export;
document.querySelector("#import-label span").textContent = T.import;
$("docs-link").textContent = T.docs;
$("docs-link").href = "/docs?lang=" + LANG;
if ($("web-link")) $("web-link").textContent = T.web_link;
if ($("beats-link")) $("beats-link").textContent = T.beats_link;
if ($("apps-link")) $("apps-link").textContent = T.apps_link;
if ($("share-link")) $("share-link").textContent = T.share_link;
$("secrets-link").textContent = T.secrets_link;
// ---- relays of internet sharing: their PCs, a new PC, the env for containers

const pick = { relay: null, ids: [] };
function pcRows(r) {
  const listed = Array.isArray(r.pcs) ? r.pcs : [];
  const rows = listed.map((p) => ({ ...p }));
  // Seen connected here before and not on the relay's list now: the relay
  // restarted while this PC was off. Down since this monitor last saw it.
  const seen = r.seen || {};
  for (const id of Object.keys(seen)) if (!rows.some((p) => p.id === id)) rows.push({ id, absent: true, connected: false, seen_secs_ago: Math.max(0, (state.now || 0) - seen[id]) });
  for (const id of Object.keys(r.invited || {})) if (!rows.some((p) => p.id === id)) rows.push({ id, never: true });
  return rows;
}
// Joined from the public invitation and not approved here yet.
const pendingPc = (r, p) => p.public && !(r.invited || {})[p.id];
// A PC the relay knew that is not connected now: a client's machine off,
// or its internet down. Shown on the card's title too, closed or not.
const downPcs = (r) => r.code ? [] : pcRows(r).filter((p) => !p.never && !p.connected && !p.waiting && !pendingPc(r, p));
function flagText(p) {
  const ports = Object.entries(p.ports || {}).map(([port, n]) => `${port} (${n})`).join(", ");
  return (p.flags || []).map((f) => f === "many_users" ? fmt(T.flags.many_users, p.users_hour) : `${T.flags[f] || f}${ports ? ": " + ports : ""}`);
}
// The relay's certificate expires within 14 days (its renewal is not running).
const certSoon = (r) => !r.code && r.certificate && typeof r.certificate.days_left === "number" && r.certificate.days_left < 14;
// Not connected because the PC waits (paused, battery, ...): said, not an alarm.
const waitingPcs = (r) => r.code ? [] : pcRows(r).filter((p) => p.waiting);
function waitText(w) {
  const why = (T.waits || {})[w.code] || w.code;
  if (w.resumes_secs == null) return fmt(T.pc_wait, why);
  const at = new Date(Date.now() + w.resumes_secs * 1000);
  return fmt(T.pc_wait_until, at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }), why);
}
function renderRelays() {
  const relays = state.relays || [];
  if (pick.relay && !relays.some((r) => r.name === pick.relay)) { pick.relay = null; pick.ids = []; }
  const down = relays.flatMap((r) => downPcs(r).map((p) => p.id));
  // Something unusual to look at: a flag on a PC, or an address trying passwords.
  const flagged = relays.flatMap((r) => r.code ? [] : [...pcRows(r).filter((p) => (p.flags || []).length).map((p) => p.id), ...(r.suspects || []).map((x) => x.from)]);
  const pending = relays.flatMap((r) => r.code ? [] : pcRows(r).filter((p) => pendingPc(r, p)).map((p) => p.id));
  const expiring = relays.filter((r) => certSoon(r)).map((r) => `${r.name}: ${fmt(T.relay_cert, r.certificate.days_left)}`);
  $("relays-alert").textContent = [
    ...expiring,
    down.length ? fmt(T.relays_alert, down.length, down.join(", ")) : "",
    flagged.length ? fmt(T.relays_flag_alert, flagged.join(", ")) : "",
    pending.length ? fmt(T.relay_pending, pending.join(", ")) : "",
  ].filter(Boolean).join(" · ");
  const count = down.length + flagged.length;
  document.title = (count ? `(${count}) ` : "") + document.title.replace(/^\(\d+\) /, "");
  $("relays-list").innerHTML = relays.length ? relays.map((r) => {
    const rows = pcRows(r);
    const on = rows.filter((p) => p.connected);
    const sum = (key) => on.reduce((n, p) => n + (p[key] || 0), 0);
    const off = downPcs(r).map((p) => p.id);
    const waits = waitingPcs(r).map((p) => p.id);
    const pending = rows.filter((p) => pendingPc(r, p)).map((p) => p.id);
    const flagged = rows.filter((p) => (p.flags || []).length).map((p) => p.id);
    const stopped = rows.filter((p) => p.suspended || (r.suspended || []).includes(p.id)).map((p) => p.id);
    const extra = [[pending, "warn", T.relay_pending], [flagged, "bad", T.relay_flagged], [stopped, "warn", T.relay_suspended]]
      .filter(([ids]) => ids.length).map(([ids, cls, text]) => ` <span class="${cls}">${esc(fmt(text, ids.join(", ")))}</span>`).join("");
    const suspects = (r.suspects || []).map((x) => `${x.from} (${x.wrong_logins})`).join(", ");
    const cert = certSoon(r) ? ` <span class="bad">${esc(fmt(T.relay_cert, r.certificate.days_left))}</span>` : "";
    const head = (r.code
      ? `<span class="bad">${esc(T.codes[r.code] || r.code)}</span> <span class="muted small">${esc(r.detail)}${r.hint ? " — " + esc(r.hint) : ""}</span>`
      : r.ok_at ? `<span class="ok">${esc(fmt(T.relay_sum, on.length, rows.length, sum("streams"), sum("users")))}</span>${off.length ? ` <span class="bad">${esc(fmt(T.relay_down, off.join(", ")))}</span>` : ""}${waits.length ? ` <span class="warn">${esc(fmt(T.relay_waiting, waits.join(", ")))}</span>` : ""}${extra}` : `<span class="muted">${esc(T.first)}</span>`) + cert;
    const body = rows.length ? `<div class="table-wrap"><table><thead><tr><th scope="col"><span class="monitor-sr-only">${esc(T.select_pc)}</span></th><th>${esc(T.pc)}</th><th>${esc(T.pc_state)}</th><th>${esc(T.pc_from)}</th><th>${esc(T.pc_streams)}</th><th>${esc(T.pc_users)}</th><th>${esc(T.pc_busy)}</th><th>${esc(T.pc_bytes)}</th><th>${esc(T.pc_version)}</th><th>${esc(T.pc_value)}</th><th scope="col">${esc(T.actions)}</th></tr></thead><tbody>${rows.map((p) => {
      const n = pick.relay === r.name ? pick.ids.indexOf(p.id) : -1;
      const value = (r.invited || {})[p.id];
      const suspended = p.suspended || (r.suspended || []).includes(p.id);
      const flags = flagText(p);
      const notes = (pendingPc(r, p) ? ` <span class="warn small">${esc(T.pc_pending)}</span>` : "")
        + (suspended ? ` <span class="warn small">${esc(T.pc_suspended)}</span>` : "")
        + flags.map((f) => ` <span class="bad small">${esc(f)}</span>`).join("");
      const actions = (pendingPc(r, p) && !p.absent ? `<button type="button" class="small primary" data-approve="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_approve)}</button> ` : "")
        + (p.never ? "" : suspended ? `<button type="button" class="small" data-resume="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_resume)}</button> ` : `<button type="button" class="small" data-suspend="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_suspend)}</button> `);
      const stateText = p.never ? `<span class="muted">${esc(T.pc_never)}</span>`
        : p.connected ? `<span class="ok">${esc(fmt(T.pc_up, span(p.connected_secs ?? 0)))}</span>`
        : p.waiting ? `<span class="warn">${esc(waitText(p.waiting))}</span>`
        : `<span class="bad">${esc(fmt(T.pc_down, span(p.seen_secs_ago ?? 0)))}</span>`;
      return `<tr><td class="pick"><button type="button" class="small" data-pick="${esc(p.id)}" data-relay="${esc(r.name)}">${n >= 0 ? `<span class="order">${n + 1}</span>` : "+"}</button></td>
        <td class="mono"><span class="dot ${p.connected ? "ok" : p.never ? "" : p.waiting ? "warn" : "bad"}"></span> ${esc(p.id)}</td>
        <td>${stateText}${notes}</td>
        <td class="mono">${esc(p.from || "")}</td>
        <td>${p.never || p.absent ? "" : esc(`${p.streams ?? p.open ?? 0}/140`)}</td>
        <td>${p.never || p.absent ? "" : esc(p.users ?? 0)}</td>
        <td class="${p.busy ? "warn" : ""}">${p.never || p.absent ? "" : esc(p.busy ?? 0)}${p.busy_secs_ago != null ? ` <span class="muted small">(${esc(span(p.busy_secs_ago))})</span>` : ""}</td>
        <td>${p.never || p.absent ? "" : esc(`${bytes(p.received_bytes || 0)} / ${bytes(p.sent_bytes || 0)}`)}</td>
        <td class="mono ${p.version && p.version !== state.version ? "warn" : ""}">${p.never ? "" : p.version ? esc(p.version) : p.from ? `<span class="warn">${esc(T.pc_old)}</span>` : ""}</td>
        <td class="mono">${value ? esc(value) : ""}</td>
        <td class="actions">${actions}${value || (r.seen || {})[p.id] != null ? `<button type="button" class="small" data-forget="${esc(p.id)}" data-relay="${esc(r.name)}">${esc(T.pc_forget)}</button>` : ""}</td></tr>`;
    }).join("")}</tbody></table></div>${suspects ? `<p class="bad small">${esc(fmt(T.relay_suspects, suspects))}</p>` : ""}<p class="muted small">${esc(T.pick_note)}</p>` : "";
    return `<div class="relay"><div class="row"><strong>${esc(r.name)}</strong> <span class="mono muted">${esc((r.tls ? "TLS " : "") + r.address)}</span> ${head}
      <span class="grow"></span>
      <button type="button" class="small primary" data-invite="${esc(r.name)}">${esc(T.relay_new_pc)}</button>
      <button type="button" class="small" data-new-server="${esc(r.name)}">${esc(T.relay_new_server)}</button>
      <button type="button" class="small" data-public="${esc(r.name)}">${esc(T.relay_public)}</button>
      <button type="button" class="small" data-env="${esc(r.name)}">${esc(T.relay_env)}</button>
      <button type="button" class="small" data-relay-edit="${esc(r.name)}">${esc(T.edit)}</button>
      <button type="button" class="small danger" data-relay-remove="${esc(r.name)}">${esc(T.remove)}</button></div>${body}${serversLine(r)}</div>`;
  }).join("") : `<p class="muted small">${esc(T.relay_none)}</p>`;
}

// The servers reached through a relay (0.2.50): their state only; each is
// on the list of servers above, read like any other.
function serversLine(r) {
  const list = Array.isArray(r.servers) ? r.servers : [];
  if (r.code || !list.length) return "";
  const names = list.map((s) => `<span class="${s.connected ? "ok" : "bad"}">${esc(fmt(s.connected ? T.srv_up : T.srv_down, s.id))}</span>`).join(", ");
  return `<p class="small">${fmt(esc(T.relay_servers), names)}</p>`;
}

const nsField = (name) => $("ns-form").elements.namedItem(name);
// A Windows server runs scripts, by their addresses; its desktop opens on the
// web panel (0.3.12).
function nsSystem() {
  const windows = nsField("windows").checked;
  $("ns-desktop").hidden = $("ns-scripts").hidden = !windows;
  $("ns-allow").textContent = windows ? T.ns_allow_windows : T.ns_allow;
  nsField("allowlist").placeholder = windows ? "https://scripts.example.com/rpa/" : "ghcr.io/you/worker";
}
nsField("windows").addEventListener("change", nsSystem);
function openNewServer(relay) {
  $("ns-form").reset();
  nsField("scripts").value = store.get(OWN_FOLDER) || "";
  nsSystem();
  $("ns-form").dataset.relay = relay;
  $("ns-title").textContent = fmt(T.ns_title, relay);
  $("ns-ask").hidden = false;
  $("ns-out").hidden = true;
  $("ns-go").hidden = false;
  $("ns-copy").hidden = true;
  $("ns-error").hidden = true;
  $("ns-line").value = "";
  openDialog($("ns-dialog"));
}
$("ns-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const r = await call("/api/relays/server", { relay: $("ns-form").dataset.relay, id: nsField("id").value, allowlist: nsField("allowlist").value,
    windows: nsField("windows").checked, desktop: nsField("windows").checked && nsField("desktop").checked,
    scripts: nsField("windows").checked ? nsField("scripts").value : "" });
  if (!r.ok) { $("ns-error").textContent = r.data.error; $("ns-error").hidden = false; return; }
  if (nsField("windows").checked && ownFolder(nsField("scripts").value)) store.set(OWN_FOLDER, ownFolder(nsField("scripts").value));
  $("ns-error").hidden = true;
  $("ns-ask").hidden = true;
  $("ns-out").hidden = false;
  $("ns-go").hidden = true;
  $("ns-copy").hidden = false;
  $("ns-line").value = r.data.lines.linux || r.data.lines.windows;
  $("ns-note").textContent = fmt(r.data.lines.linux ? T.ns_note : T.ns_note_windows, r.data.url);
  $("ns-close").textContent = T.log_close;
  refresh();
});
$("ns-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("ns-line").value); $("ns-copy").textContent = T.env_copied; } catch (_) { $("ns-line").select(); }
});
$("ns-close").addEventListener("click", () => $("ns-dialog").close());
$("ns-dialog").addEventListener("close", () => { $("ns-line").value = ""; $("ns-copy").textContent = T.i_copy; $("ns-close").textContent = T.cancel; });

let envNow = null;
function showEnv(name) {
  const r = (state.relays || []).find((x) => x.name === name);
  const msg = (text, cls) => { $("env-msg").className = "small " + (cls || "muted"); $("env-msg").textContent = text; };
  $("env-box").hidden = false;
  msg("");
  const ids = pick.relay === name ? pick.ids : [];
  if (!r || !ids.length) { envNow = null; $("env-out").value = ""; $("env-note").className = "small warn"; $("env-note").textContent = T.env_pick; return; }
  const values = ids.map((id) => (r.invited || {})[id] || null);
  const unknown = ids.find((id, i) => !values[i]);
  const named = [...new Set(values.filter(Boolean))];
  if (named.length > 1) { envNow = null; $("env-out").value = ""; $("env-note").className = "small bad"; $("env-note").textContent = fmt(T.env_mixed, named.join(", ")); return; }
  const value = named[0] || "INTERNET_" + unknown.toUpperCase().replace(/[-.]/g, "_");
  const login = `${ids.join("+")}:{{kv.${value}}}@${r.proxy}`;
  const scheme = r.tls ? "https" : "http";
  envNow = { HTTPS_PROXY: `${scheme}://${login}`, HTTP_PROXY: `${scheme}://${login}`, PROXY_STATUS_URL: `${scheme}://${login}/status`, EGRESS_PROXY_URL: `${scheme}://${login}` };
  $("env-out").value = Object.entries(envNow).map(([k, v]) => `${k}=${v}`).join("\n");
  $("env-note").className = "small " + (unknown ? "warn" : "muted");
  $("env-note").textContent = fmt(T.env_note, ids.join(" → "), value) + (unknown ? " " + fmt(T.env_unknown, unknown, value) : "");
}
$("env-copy").addEventListener("click", async () => {
  if (!envNow) return;
  const text = JSON.stringify({ env: envNow }, null, 2);
  try { await navigator.clipboard.writeText(text); } catch (_) { $("env-out").value = text; $("env-out").select(); }
  $("env-msg").className = "small ok"; $("env-msg").textContent = T.env_copied;
});
// The real password, only on this explicit ask: the monitor puts it in, the
// page copies it and keeps nothing (envNow keeps {{kv.NAME}}).
for (const [id, json] of [["env-real-env", false], ["env-real-json", true]]) {
  $(id).addEventListener("click", async () => {
    if (!envNow || !(await ask({ text: fmt(T.env_real_confirm, pick.ids.join(" → ")), ok: T.do_copy_real, danger: true }))) return;
    const r = await call("/api/relays/env", { relay: pick.relay, ids: pick.ids });
    if (!r.ok) { $("env-msg").className = "small bad"; $("env-msg").textContent = r.data.error; return; }
    const env = Object.fromEntries(Object.keys(envNow).map((k) => [k, r.data.env[k]]));
    const text = json ? JSON.stringify({ env }, null, 2) : Object.entries(env).map(([k, v]) => `${k}=${v}`).join("\n");
    try { await navigator.clipboard.writeText(text); } catch (_) { $("env-out").value = text; $("env-out").select(); }
    $("env-msg").className = "small ok"; $("env-msg").textContent = T.env_real_copied;
  });
}
$("env-use").addEventListener("click", () => {
  if (!envNow || !selected) return;
  let request;
  try { request = JSON.parse($("push-request").value); } catch (e) { $("env-msg").className = "small bad"; $("env-msg").textContent = fmt(T.bad_json, e.message); return; }
  request.env = { ...(request.env || {}), ...envNow };
  $("push-request").value = JSON.stringify(request, null, 2);
  openPush();
  $("env-msg").className = "small ok"; $("env-msg").textContent = T.env_used;
});

document.addEventListener("click", async (event) => {
  const el = event.target.closest("button");
  if (!el) return;
  const d = el.dataset;
  if (d.pick) {
    if (pick.relay !== d.relay) { pick.relay = d.relay; pick.ids = []; }
    const i = pick.ids.indexOf(d.pick);
    if (i >= 0) pick.ids.splice(i, 1); else pick.ids.push(d.pick);
    renderRelays();
    if (!$("env-box").hidden) showEnv(d.relay);
  } else if (d.env) {
    showEnv(d.env);
  } else if (d.invite) {
    openInvite(d.invite);
  } else if (d.newServer) {
    openNewServer(d.newServer);
  } else if (d.relayEdit) {
    openRelay((state.relays || []).find((r) => r.name === d.relayEdit));
  } else if (d.relayRemove) {
    if (!(await ask({ text: fmt(T.relay_confirm_remove, d.relayRemove), ok: T.do_remove, danger: true }))) return;
    const r = await call("/api/relays/remove", { name: d.relayRemove });
    flash(r.ok ? "" : r.data.error, "bad");
    refresh();
  } else if (d.approve) {
    const value = "INTERNET_" + d.approve.toUpperCase().replace(/[-.]/g, "_");
    if (!(await ask({ text: fmt(T.pc_confirm_approve, d.approve, value), ok: T.pc_approve }))) return;
    const r = await call("/api/relays/approve", { relay: d.relay, id: d.approve });
    flash(r.ok ? "" : r.data.error, "bad");
    refresh();
  } else if (d.suspend || d.resume) {
    const id = d.suspend || d.resume;
    if (d.suspend && !(await ask({ text: fmt(T.pc_confirm_suspend, id), ok: T.do_suspend, danger: true }))) return;
    const r = await call(d.suspend ? "/api/relays/suspend" : "/api/relays/resume", { relay: d.relay, id });
    if (!r.ok) flash(r.data.error, "bad");
    else if (!r.data.applied) flash(fmt(T.pc_not_applied, r.data.error || ""), "warn");
    refresh();
  } else if (d.public) {
    openPublic(d.public);
  } else if (d.forget) {
    if (!(await ask({ text: fmt(T.pc_confirm_forget, d.forget), ok: T.do_remove, danger: true }))) return;
    const r = await call("/api/relays/forget", { relay: d.relay, id: d.forget });
    if (!r.ok) flash(r.data.error, "bad");
    pick.ids = pick.ids.filter((id) => id !== d.forget);
    refresh();
  }
});

const relayField = (name) => $("relay-form").elements.namedItem(name);
function openRelay(relay) {
  $("relay-form").reset();
  $("relay-title").textContent = relay ? fmt(T.relay_edit_title, relay.name) : T.relay_add_title;
  relayField("name").value = relay ? relay.name : "";
  relayField("name").readOnly = !!relay;
  relayField("address").value = relay ? relay.address : "";
  relayField("proxy").value = relay ? relay.proxy : "";
  relayField("tls").checked = relay ? !!relay.tls : true;
  relayField("fingerprint").value = relay ? relay.fingerprint || "" : "";
  relayField("token").required = !relay;
  $("relay-token-note").textContent = relay ? T.token_keep : T.token_new;
  $("relay-join-note").textContent = relay && relay.has_join_token ? T.token_keep : T.token_new;
  $("relay-error").hidden = true;
  openDialog($("relay-dialog"));
}
$("relay-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const r = await call("/api/relays", { name: relayField("name").value, address: relayField("address").value, token: relayField("token").value, proxy: relayField("proxy").value,
    tls: relayField("tls").checked, fingerprint: relayField("fingerprint").value, join_token: relayField("join_token").value });
  relayField("token").value = "";
  relayField("join_token").value = "";
  if (!r.ok) { $("relay-error").textContent = r.data.error; $("relay-error").hidden = false; return; }
  $("relay-dialog").close();
  $("relays-card").open = true;
  setTimeout(refresh, 800);
});
$("relay-cancel").addEventListener("click", () => { relayField("token").value = ""; relayField("join_token").value = ""; $("relay-dialog").close(); });
$("relay-add").addEventListener("click", () => openRelay(null));

// The line is kept only while the dialog is open, and shown once.
let invited = null;
const inviteField = (name) => $("invite-form").elements.namedItem(name);
function openInvite(relay) {
  invited = null;
  $("invite-form").reset();
  $("invite-form").dataset.relay = relay;
  $("invite-title").textContent = fmt(T.i_title, relay);
  const r = (state.relays || []).find((x) => x.name === relay);
  const groups = [...new Set(Object.values((r && r.invited) || {}).map((v) => v.replace(/^INTERNET_/, "").toLowerCase()))];
  $("invite-groups").innerHTML = groups.map((g) => `<option value="${esc(g)}">`).join("");
  $("invite-ask").hidden = false;
  $("invite-out").hidden = true;
  $("invite-once").hidden = false;
  $("invite-container").hidden = false;
  $("invite-go").hidden = false;
  $("invite-copy").hidden = true;
  $("invite-message").hidden = true;
  $("invite-error").hidden = true;
  $("invite-line").value = "";
  openDialog($("invite-dialog"));
}
async function openPublic(relay) {
  const r = await call("/api/relays/public", { relay });
  if (!r.ok) { flash(r.data.error, "bad"); return; }
  openInvite(relay);
  invited = r.data;
  $("invite-title").textContent = fmt(T.i_public_title, relay);
  $("invite-ask").hidden = true;
  $("invite-out").hidden = false;
  $("invite-once").hidden = true;
  $("invite-container").hidden = true;
  $("invite-go").hidden = true;
  $("invite-copy").hidden = false;
  $("invite-message").hidden = false;
  $("invite-close").textContent = T.log_close;
  $("invite-note").textContent = T.i_public_note;
  paintInvite();
}
function paintInvite() {
  if (!invited) return;
  $("invite-line").value = invited.lines[inviteField("kind").value] || "";
  $("invite-message").hidden = inviteField("kind").value === "container";
}
$("invite-form").addEventListener("change", (e) => { if (e.target.name === "kind") paintInvite(); });
$("invite-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const r = await call("/api/relays/invite", { relay: $("invite-form").dataset.relay, id: inviteField("id").value, group: inviteField("group").value });
  if (!r.ok) { $("invite-error").textContent = r.data.error; $("invite-error").hidden = false; return; }
  invited = r.data;
  $("invite-error").hidden = true;
  $("invite-ask").hidden = true;
  $("invite-out").hidden = false;
  $("invite-go").hidden = true;
  $("invite-copy").hidden = false;
  $("invite-message").hidden = false;
  $("invite-close").textContent = T.log_close;
  $("invite-note").textContent = invited.reused ? fmt(T.i_reused, invited.group, invited.value) : fmt(T.i_new, invited.value);
  paintInvite();
  refresh();
});
$("invite-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("invite-line").value); $("invite-copy").textContent = T.env_copied; } catch (_) { $("invite-line").select(); }
});
// The line with what it does, how to pause it and the guide: for the
// client, or the client's AI assistant, to run it at the machine.
$("invite-message").addEventListener("click", async () => {
  const kind = inviteField("kind").value;
  let text = fmt(T.i_msg, T.i_where[kind] || "", $("invite-line").value);
  // A public line carries no password: no warning about sharing it.
  if (invited && !invited.id) text = text.slice(0, text.lastIndexOf("\n\n"));
  try { await navigator.clipboard.writeText(text); $("invite-message").textContent = T.env_copied; } catch (_) { $("invite-line").value = text; $("invite-line").select(); }
});
$("invite-close").addEventListener("click", () => $("invite-dialog").close());
$("invite-dialog").addEventListener("close", () => { invited = null; $("invite-line").value = ""; $("invite-copy").textContent = T.i_copy; $("invite-message").textContent = T.i_message; $("invite-close").textContent = T.cancel; });

$("read-fp").textContent = T.read_fp;
$("form-save").textContent = T.save;
$("form-cancel").textContent = T.cancel;
$("local-load").textContent = T.local_load;
$("push-docs").textContent = T.push_docs;
$("push-docs").href = "/docs?lang=" + LANG + "#push";
$("relays-docs").href = "/docs?lang=" + LANG + "#relays";
$("push-request").value = "{}";
for (const [id, key] of [["push-check", "check"], ["push-repeat", "push_repeat"], ["push-cron", "push_cron"], ["log-first-error", "log_first_error"], ["restore-open", "restore_open"], ["restore-go", "restore_go"], ["restore-cancel", "cancel"], ["snap-save", "export"], ["snap-cancel", "cancel"], ["ended-csv", "csv_ended"], ["tpl-load", "tpl_load"], ["tpl-save", "tpl_save"], ["tpl-delete", "tpl_delete"], ["copy-curl", "copy_curl"], ["copy-n8n", "copy_n8n"], ["image-pull", "image_pull"], ["image-check", "image_check"], ["kv-save", "kv_save"], ["relay-add", "relay_add"], ["relays-docs", "relays_docs"], ["relay-save", "save"], ["relay-cancel", "cancel"], ["invite-go", "i_make"], ["invite-copy", "i_copy"], ["invite-message", "i_message"], ["invite-close", "cancel"], ["ns-go", "ns_make"], ["ns-copy", "i_copy"], ["ns-close", "cancel"], ["env-copy", "env_copy"], ["env-use", "env_use"], ["env-real-env", "env_real_env"], ["env-real-json", "env_real_json"], ["log-screen", "take_control"], ["log-refresh", "log_refresh"], ["log-copy", "log_copy"], ["log-ai", "log_ai"], ["log-download", "log_download"], ["log-close", "log_close"], ["scripts-close", "log_close"]]) $(id).textContent = T[key];
$("ended-search").placeholder = T.f_search;
$("scripts-search").placeholder = T.scripts_search;
$("scripts-search").setAttribute("aria-label", T.scripts_search);
$("scripts-own-line").setAttribute("aria-label", T.scripts_own_line);
$("log-filter").placeholder = T.log_filter;
$("ended-failed").checked = endedPrefs.failed;
$("ended-short").checked = endedPrefs.short;
$("ended-short").parentElement.title = T.f_short_title;
$("ended-limit").value = String(endedPrefs.limit);
paintNotify();
document.querySelectorAll("[data-t]").forEach((el) => { el.textContent = T[el.dataset.t]; });
document.addEventListener("click", (event) => {
  const menu = $("more-menu");
  if (menu.open && (!menu.contains(event.target) || event.target.closest(".menu-list > :is(button, a)"))) menu.open = false;
});
$("more-menu").addEventListener("keydown", (event) => {
  if (event.key !== "Escape" || !event.currentTarget.open) return;
  event.currentTarget.open = false;
  event.currentTarget.querySelector("summary").focus();
});
every(refresh, 5);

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

let repeatEditor = null;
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
const sizeSaid = (n) => fmt(T.size_is, `${(n >= GIB ? n / GIB : n / 1024 ** 2).toLocaleString(LANG === "pt" ? "pt-BR" : "en-US", { maximumFractionDigits: 2, useGrouping: false })} ${n >= GIB ? "GiB" : "MiB"}`);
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
async function openRepeatEnvironment(name,id) {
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
const notices = {REPEAT_SERVER_STALE:T.task_stale, REPEAT_OVERDUE:T.task_late,
  REPEAT_WARNING:T.recent_failure, REPEAT_START_FAILED:T.failed_start, REPEAT_FAILING:T.task_failing, REPEAT_NO_SUCCESS:T.task_no_success, REPEAT_LONG_RUNNING:T.task_long};
$("fleet-filter").placeholder = T.task_search;
$("fleet-filter").setAttribute("aria-label", T.task_search);
$("kv-name").setAttribute("aria-label", T.kv_name);
$("kv-value").setAttribute("aria-label", T.kv_value);
for (const label of [T.task_attention,T.task_due,T.server,T.client_name]) $("fleet-sort").add(new Option(label));
$("fleet-sort").setAttribute("aria-label", T.sort_by);
$("fleet-filter").oninput = $("fleet-sort").onchange = renderFleet;
function renderFleet() {
  if (!state) return;
  const alerts = state.operations?.attention || [];
  const byTask=new Map();
  for(const alert of alerts) {
    const key=JSON.stringify([alert.server,alert.id]);
    if (!byTask.has(key)) byTask.set(key,[]);
    byTask.get(key).push(notices[alert.code]);
  }
  const rows = [];
  const query = $("fleet-filter").value.trim().toLowerCase();
  for (const s of state.servers) {
    const list = s.repeats?.repeats || [];
    const down = stale(s) || s.code || s.repeats_failed || (s.health?.repeats && !s.repeats);
    for (const r of list) {
      const flags = down ? [T.task_stale] : byTask.get(JSON.stringify([s.name,r.id])) || [];
      const client = r.metadata?.client || "";
      const tags = (r.metadata?.tags || []).join(", ");
      const name = r.job_key || r.label || r.image || r.id || "–";
      const status = T.repeat_states?.[r.state] || r.state || "";
      const text = [name,r.label,r.image,r.id,client,tags,serverName(s),s.name,status,r.state,...flags].join(" ").toLowerCase();
      if (!text.includes(query)) continue;
      rows.push({s,r,name,client,tags,status,flags});
    }
  }
  const sort = $("fleet-sort").selectedIndex;
  rows.sort((a,b)=>[b.flags.length-a.flags.length,(a.r.next_at??Infinity)-(b.r.next_at??Infinity),
    serverName(a.s).localeCompare(serverName(b.s)),a.client.localeCompare(b.client)][sort] || a.name.localeCompare(b.name));
  $("fleet-count").textContent = rows.length + (alerts.length ? " · "+T.task_attention+" "+alerts.length : "");
  $("fleet-list").innerHTML = '<table class="cards"><thead><tr>'+[T.automations,T.client_name,T.server,T.state,T.task_due,T.actions].map(x=>'<th>'+esc(x)+'</th>').join("")+
    '</tr></thead><tbody>'+rows.map(({s,r,name,client,tags,status,flags})=>
      `<tr><td data-label="${esc(T.automations)}"><div>${esc(name)}<div class="small muted">${esc(r.image||"")}</div></div></td>
      <td data-label="${esc(T.client_name)}"><div>${esc(client) || "–"}<div class="small muted">${esc(tags)}</div></div></td>
      <td data-label="${esc(T.server)}"><div>${esc(serverName(s))}</div></td>
      <td data-label="${esc(T.state)}"><div>${esc(status)}<div class="warn small">${esc(flags.join(" · "))}</div></div></td>
      <td data-label="${esc(T.task_due)}"><div>${r.next_at ? esc(when(r.next_at)) : "–"}</div></td>
      <td class="actions">${r.stats ? `<button data-fleet="${esc(r.id)}" data-machine="${esc(s.name)}">${esc(T.manage_task)}</button>` : r.id ? esc(T.task_legacy) : ""}</td></tr>`).join("")+"</tbody></table>";
}
let task = null;
function showTask(a) {
  task=a;
  $("auto-title").textContent=[a.name,a.definition.job_key || a.definition.image].filter(Boolean).join(" · ");
  $("auto-editor").hidden=!a.id;
  $("auto-note").textContent="";
  $("auto-info").textContent="";
  $("auto-history").closest("details").open=false;
  $("auto-target").replaceChildren(...state.servers.map(s=>new Option(serverName(s),s.name)));
  $("auto-target").value=a.name || selected;
  openDialog($("automation-dialog"));
}
async function manageTask(name,id) {
  const s=state.servers.find(s=>s.name===name);
  const r=s?.repeats?.repeats.find(r=>r.id===id);
  if (!r) return;
  const target={name,id,binding:s.binding};
  const result=await call("/api/automations/manage",target);
  if (!result.ok || !result.data.data?.definition || !Array.isArray(result.data.data.history?.recent)) {flash(T.task_error,"warn");refresh();return;}
  if ($("automation-dialog").open) return;
  const {definition,history:h,needs_command,needs_callback}=result.data.data;
  const current = result.data.data;
  const paused = current.paused ?? (r.state === "paused");
  showTask({...target,definition,paused,revision:current.revision,needs_command,needs_callback});
  $("auto-info").textContent=fmt(T.task_stats,h.runs_24h,h.success_pct?.toFixed(1)??"–",h.average_secs??"–",h.consecutive_failures,h.last_success?when(h.last_success):"–")+
    (paused?" · "+(current.paused_until?when(current.paused_until):T.task_indefinite):"")+(r.active?" · "+T.task_active:"");
  $("auto-history").innerHTML='<table><tbody>'+h.recent.map(j=>`<tr><td>${esc(when(j.started_at))}</td>
   <td>${esc(j.reason||T.task_active)}</td><td>${esc(j.exit_code??"–")}</td><td><button data-log="${esc(j.id)}" data-server="${esc(name)}">${esc(T.log)}</button></td></tr>`).join("")+"</tbody></table>";
  const p=definition.repeat,m=definition.metadata||{};
  $("auto-client").value=m.client||"";
  $("auto-tags").value=(m.tags||[]).join(", ");
  $("auto-description").value=m.description||"";
  $("interval-fields").hidden=!!p.cron;
  $("cron-fields").hidden=!p.cron;
  $("auto-cron").value=p.cron||"";
  $("auto-secs").value=p.after_secs||"";
  $("auto-night").value=p.night_hours||"";
  $("auto-night-secs").value=p.night_after_secs||"";
  $("auto-yield").checked=!!p.yield;
  $("auto-pause").textContent=paused?T.task_resume:T.task_pause;
  $("until-label").hidden=paused;
  $("auto-until").value="";
}
// Pause or resume from the list (0.4.8), by the revision read just now.
async function pauseRepeat(name,id) {
  const s=state.servers.find(s=>s.name===name);
  const r=s?.repeats?.repeats.find(r=>r.id===id);
  if (!r) return;
  const target={name,id,binding:s.binding};
  const read=await call("/api/automations/manage",target);
  const current=read.data?.data;
  if (!read.ok || current?.revision===undefined) {flash(T.task_error,"warn");refresh();return;}
  const paused=current.paused ?? (r.state==="paused");
  const label=r.label||r.job_key||r.image||r.id;
  const twice=paused?onElsewhere(name,r):"";
  const answer=await ask({text:fmt(paused?T.confirm_resume_repeat:T.confirm_pause_repeat,label)+(twice?" "+fmt(T.resume_twice,twice):""),danger:!!twice,ok:paused?T.task_resume:T.task_pause,choices:paused?undefined:pauseFor()});
  if (!answer) return;
  const secs=paused?null:pauseSecs(answer);
  const edit={revision:current.revision,paused:!paused,...(secs?{until:state.now+secs}:{})};
  const result=await call("/api/automations/manage",{...target,edit});
  if (result.ok && result.data.data?.revision===current.revision+1) flash(paused?fmt(T.repeat_resumed,label):secs?fmt(T.repeat_paused_until,label,stamp(edit.until)):fmt(T.repeat_paused,label),"ok");
  else flash(result.status>=400 && result.status<500 ? T.task_error:T.task_unknown,"warn");
  refresh();
}
$("automation-dialog").onclose=()=>{task=null;};
$("auto-env").onclick=()=>{const a=task;if (!a?.id) return;$("automation-dialog").close();openRepeatEnvironment(a.name,a.id);};
$("env-auto").onclick=async()=>{const e=repeatEditor;if (!e || e.busy) return;$("repeat-env-dialog").close();await manageTask(e.name,e.id);};
async function changeTask(pause) {
  const a=task;
  if (!a || a.busy) return;
  a.busy=true;
  try {
    const edit={revision:a.revision};
    let details=a.name+" · "+a.id+"\n";
    if (pause) {
      edit.paused=!a.paused;
      details+=$("auto-pause").textContent;
      const row=a.paused&&state.servers.find(s=>s.name===a.name)?.repeats?.repeats.find(r=>r.id===a.id);
      const twice=row?onElsewhere(a.name,row):"";
      if (twice) details+="\n\n"+fmt(T.resume_twice,twice);
      if (edit.paused && $("auto-until").value) {
        edit.until=Math.floor(new Date($("auto-until").value).getTime()/1000);
        if (!(edit.until>state.now)) {note("auto-note",T.task_error,"bad");return;}
        details+=" · "+when(edit.until);
      }
    } else {
      edit.metadata={client:$("auto-client").value,description:$("auto-description").value,
        tags:$("auto-tags").value.split(",").map(t=>t.trim()).filter(Boolean)};
      edit.repeat=a.definition.repeat.cron ? {cron:$("auto-cron").value.trim()} : {after_secs:Number($("auto-secs").value),yield:$("auto-yield").checked};
      if (!edit.repeat.cron && ($("auto-night").value || $("auto-night-secs").value)) {
        edit.repeat.night_hours=$("auto-night").value;
        edit.repeat.night_after_secs=Number($("auto-night-secs").value);
      }
      details+=JSON.stringify(edit,null,2);
      if (edit.repeat.cron) {
        const p=await call("/api/cron",{name:a.name,cron:edit.repeat.cron});
        if (task!==a) return;
        if (!p.ok || !p.data.next.length) {note("auto-note",T.task_error,"bad");return;}
        details+="\n"+fmt(T.cron_next,p.data.next.slice(0,3).map(n=>CRON_DAY.format(new Date((n.at+n.offset_secs)*1000))).join(" · "))+" "+(p.data.server_clock?T.cron_server_clock:T.cron_local_clock);
      }
    }
    if (!await ask({text:fmt(T.task_review,a.name),details,ok:T.save}) || task!==a) return;
    const result=await call("/api/automations/manage",{name:a.name,id:a.id,binding:a.binding,edit});
    if (task!==a) return;
    if (result.ok && result.data.data?.revision===a.revision+1) {
      $("automation-dialog").close();flash(fmt(T.task_saved,a.revision+1),"ok");
    } else note("auto-note",result.status>=400 && result.status<500 ? T.task_error:T.task_unknown,"warn");
    refresh();
  } finally {a.busy=false;}
}
$("auto-pause").onclick=()=>changeTask(true);
$("auto-save").onclick=()=>changeTask(false);
$("auto-export").onclick=()=>{
  const link=document.createElement("a");
  link.href=URL.createObjectURL(new Blob([JSON.stringify(task.definition,null,2)],{type:"application/json"}));
  link.download="automation.json"; link.click(); setTimeout(()=>URL.revokeObjectURL(link.href),1000);
};
$("fleet-import").onclick=()=>$("fleet-file").click();
$("fleet-file").onchange=async e=>{
  const file=e.target.files[0];e.target.value="";
  if (!file) return;
  try {
    if (file.size>65536) throw Error();
    const definition=JSON.parse(await file.text());
    const result=await call("/api/automations/validate",definition);
    if (!result.ok) throw Error();
    showTask({definition});
    $("auto-info").textContent=JSON.stringify(definition);
  } catch {flash(T.task_bad,"bad");}
};
$("auto-copy").onclick=async()=>{
  const a=task,name=$("auto-target").value;
  const v=await call("/api/automations/validate",a.definition);
  if (a!==task) return;
  if (!v.ok) {note("auto-note",T.task_bad,"bad");return;}
  const {request:req,names}=v.data;
  const image=await call("/api/images/state",{name,image:req.image});
  if (task!==a || name!==$("auto-target").value) return;
  if (!image.ok || image.data.answer?.state!=="ready") {note("auto-note",T.task_missing,"bad");return;}
  const warning=(a.needs_command||a.needs_callback?T.task_excluded+"\n":"")+T.copy_warning;
  if (!await ask({text:warning,details:name+"\n"+JSON.stringify(req,null,2)+"\n"+names.join(", "),ok:T.copy_task})) return;
  req.env=Object.fromEntries(names.map(k=>[k,""]));
  if (!selectServer(name)) return;
  $("push-request").value=JSON.stringify(req,null,2);
  $("required-env").value=JSON.stringify(Object.fromEntries(names.map(k=>[k,false])),null,2);
  $("push-count").value="1";repeatButton();
  $("automation-dialog").close();
  $("push-checks").textContent="";
  note("push-result",warning+" "+T.task_required+" "+names.join(", "),"warn");
  openPush();
};

function renderServerAdmin(server) {
  const health = server?.health;
  const supported = health?.machine?.profile === "server";
  $("server-admin-card").hidden = !supported;
  if (renderedAdmin !== server?.binding) {
    renderedAdmin = server?.binding;
    $("server-admin-result").replaceChildren();
  }
  // A Windows server's temporary folders (0.3.14): the cleanup goes on with
  // them after it answered, and the server's own reading says how it went.
  const pass = health?.machine?.maintenance?.last_attempt;
  $("server-admin-temp").hidden = !pass?.temp;
  $("server-admin-temp").textContent = pass?.temp ? [T.temp, when(pass.at), tempText(pass.temp)].join(" · ") : "";
  if (!supported) return;
  const excess = Math.max(0, health.slots_used - health.slots_total);
  $("server-admin-summary").textContent = [
    `${health.slots_used}/${health.slots_total} ${T.slots.toLowerCase()}`,
    excess ? fmt(T.admin_excess, excess) : "",
    stale(server) ? T.stale_data : "",
  ].filter(Boolean).join(" · ");
  for (const id of ["admin-capacity", "admin-checks"]) {
    $(id).disabled = adminBusy || !health.capacity_admin || server.stopped;
  }
  $("admin-cleanup").disabled = adminBusy || server.stopped;
}

const tempText = (temp) =>
  temp.status === "running" ? T.temp_running :
  temp.status === "interrupted" ? T.temp_interrupted :
  fmt(T.temp_done, bytes(temp.freed_bytes), temp.removed, temp.in_use);

const adminCall = (server, command) =>
  call("/api/server-admin", { name: server.name, binding: server.binding, command });

// ---- capacity (0.4.9): what each task used, what is set, what would fit

const GIB = 1024 ** 3;
const inGib = (n) => (n / GIB).toLocaleString(LANG === "pt" ? "pt-BR" : "en-US", { maximumFractionDigits: 2, useGrouping: false });
/** The three values an edit is made of; a server before 0.4.9 has the first. */
const capacityNow = (c) => ({ slots: c.effective_max_slots, job: c.max_job_memory_bytes, free: c.min_free_memory_bytes });

/** How many fit at once, as `capacity::fit` in the server says it. */
function capacityFit(want, answer) {
  const each = answer.tasks.map((t) => t.named_bytes ?? Math.min(want.job, t.wanted_bytes ?? want.job));
  if (!each.length) each.push(want.job);
  const quota = Math.max(0, answer.capacity.memory_total_bytes - want.free);
  const [least, most] = [Math.max(...each), Math.min(...each)].map((one) => Math.min(want.slots, Math.floor(quota / Math.max(1, one))));
  return least === most ? String(most) : fmt(T.capacity_range, least, most);
}

/** What changed, one line each. */
function capacityChanges(from, to) {
  return [
    from.slots !== to.slots && `${T.capacity_slots}: ${from.slots} → ${to.slots}`,
    to.job != null && from.job !== to.job && `${T.per_job}: ${bytes(from.job)} → ${bytes(to.job)}`,
    to.free != null && from.free !== to.free && `${T.capacity_free}: ${bytes(from.free)} → ${bytes(to.free)}`,
  ].filter(Boolean);
}
const changeBefore = (c) => ({ slots: c.previous, job: c.previous_max_job_memory_bytes, free: c.previous_min_free_memory_bytes });
const changeAfter = (c) => ({ slots: c.max_slots, job: c.max_job_memory_bytes, free: c.min_free_memory_bytes });

function capacityTasks(server, answer) {
  if (!answer.tasks.length) return `<p class="small muted">${esc(T.capacity_no_tasks)}</p>`;
  const rows = answer.tasks.map((t) => {
    const repeat = t.repeat_id && server.repeats?.repeats?.find((r) => r.id === t.repeat_id);
    const image = t.image.split("/").pop();
    const name = repeat?.label || repeat?.job_key || t.label || image;
    const why = t.named_bytes != null ? "" : t.oom_killed ? fmt(T.capacity_oom, t.oom_killed) : t.measured < 3 ? T.capacity_few : "";
    const kept = t.named_bytes != null ? fmt(T.capacity_named, bytes(t.reserved_bytes))
      : t.reserved_bytes === answer.capacity.max_job_memory_bytes ? fmt(T.capacity_limit, bytes(t.reserved_bytes)) : bytes(t.reserved_bytes);
    return `<tr><td><div>${esc(name)}${name === image ? "" : ` <span class="muted small">${esc(image)}</span>`}</div></td><td data-label="${esc(T.capacity_measured)}">${esc(t.measured)}</td>
      <td data-label="${esc(T.capacity_peak)}">${esc(bytes(t.memory_peak_bytes))}</td><td data-label="${esc(T.capacity_kept)}"><div>${esc(kept)}${why ? ` <span class="small ${t.oom_killed ? "bad" : "muted"}">${esc(why)}</span>` : ""}</div></td></tr>`;
  });
  const table = (list) => `<div class="table-wrap"><table class="cards capacity-tasks"><thead><tr>${[T.capacity_task, T.capacity_measured, T.capacity_peak, T.capacity_kept].map((h) => `<th>${esc(h)}</th>`).join("")}</tr></thead><tbody>${list.join("")}</tbody></table></div>`;
  return table(rows.slice(0, 8)) + (rows.length > 8 ? `<details><summary>${esc(fmt(T.capacity_more_tasks, rows.length - 8))}</summary>${table(rows.slice(8))}</details>` : "")
    + (onWindows(server) ? "" : `<p class="small muted">${esc(T.capacity_tasks_lead)}</p>`);
}

function capacityView(server, answer, changes, message) {
  const c = answer.capacity;
  const now = capacityNow(c);
  const memory = c.memory_total_bytes != null && c.max_job_memory_bytes != null;
  const said = memory ? answer.suggestion : null;
  const week = answer.worker?.week;
  const own = server.health?.own_use?.service;
  const from = (value, config, text = String) => value === config ? T.capacity_from_config : fmt(T.capacity_from_panel, text(config));
  const fields = [
    { key: "slots", label: T.capacity_slots, value: String(now.slots), said: said && String(said.max_slots), from: from(now.slots, c.configured_max_slots) },
    memory && { key: "job", label: T.capacity_job, value: inGib(now.job), unit: " GiB", said: said && inGib(said.max_job_memory_bytes), from: from(now.job, c.configured_max_job_memory_bytes, bytes) },
    memory && { key: "free", label: T.capacity_free, value: inGib(now.free), unit: " GiB", said: said && inGib(said.min_free_memory_bytes), from: from(now.free, c.configured_min_free_memory_bytes, bytes),
      note: now.free === c.default_min_free_memory_bytes ? "" : fmt(T.capacity_default, bytes(c.default_min_free_memory_bytes)) },
  ].filter(Boolean);
  const box = document.createElement("div");
  box.id = "capacity-view";
  box.innerHTML = `<h3>${esc(T.capacity)}${memory ? ` <span class="muted small">${esc(fmt(T.capacity_of, bytes(c.memory_total_bytes), fmt(T.cpus, answer.checks.cpus ?? "–")))}</span>` : ""}</h3>
    ${message ? `<p class="small ok" id="capacity-note">${esc(message)}</p>` : ""}
    ${week ? `<p class="small">${esc(fmt(T.capacity_week, week.slots_peak ?? "–", now.slots, week.memory_refusals, week.oom_killed, bytes(week.memory_min_bytes)))}</p>` : ""}
    ${own?.memory_peak_bytes ? `<p class="small" id="capacity-own">${esc(fmt(T.capacity_own, bytes(own.memory_bytes), bytes(own.memory_peak_bytes)))}</p>` : ""}
    ${memory ? capacityTasks(server, answer) : `<p class="small muted">${esc(T.capacity_old)}</p>`}
    <form id="capacity-form"><fieldset ${c.local_max_slots ? "" : "disabled"}>
      <table class="capacity-fields"><thead><tr><th>${esc(T.capacity_setting)}</th><th>${esc(T.capacity_now)}</th>${said ? `<th>${esc(T.capacity_suggested)}</th>` : ""}<th>${esc(T.capacity_from)}</th></tr></thead><tbody>
      ${fields.map((f) => `<tr><td><label for="capacity-${f.key}">${esc(f.label)}</label></td>
        <td><input id="capacity-${f.key}" ${f.key === "slots" ? 'inputmode="numeric"' : `placeholder="${esc(T.size_example)}"`} value="${esc(f.value)}" size="8" autocomplete="off" required>${f.key === "slots" ? "" : `<div class="small muted" id="capacity-${f.key}-is"></div>`}</td>
        ${said ? `<td data-label="${esc(T.capacity_suggested)}">${f.said === f.value ? esc(f.said + (f.unit || "")) : `<b>${esc(f.said + (f.unit || ""))}</b>`}</td>` : ""}
        <td class="small muted" data-label="${esc(T.capacity_from)}">${esc(f.from)}${f.note ? `<br>${esc(f.note)}` : ""}</td></tr>`).join("")}
      </tbody></table>
      ${memory ? `<p id="capacity-fit"><b></b></p>
      <p class="small" id="capacity-why">${esc(!said ? T.capacity_wait : said.reasons.length ? said.reasons.map((r) => T.capacity_reasons[r] || r).join(" ") : T.capacity_fine)}</p>` : ""}
      <div class="row">${said?.reasons.length ? `<button type="button" class="primary" id="capacity-apply">${esc(T.capacity_apply)}</button>` : ""}
        <button type="submit" ${said?.reasons.length ? "" : 'class="primary"'}>${esc(T.capacity_save)}</button>
        ${changes[0]?.revision === c.revision ? `<button type="button" id="capacity-undo">${esc(T.capacity_undo)}</button>` : ""}</div>
    </fieldset></form>
    ${c.local_max_slots ? "" : `<p class="small warn">${esc(T.capacity_off)}</p>`}
    <p class="small bad" id="capacity-error" role="alert"></p>
    ${changes.length ? `<details id="capacity-history"><summary>${esc(T.capacity_history)}</summary><ul>${changes.map((one) => `<li>${esc([when(one.at), ...capacityChanges(changeBefore(one), changeAfter(one))].join(" · "))}</li>`).join("")}</ul></details>` : ""}`;
  // A field left as it came keeps its exact bytes: the page shows two digits.
  const read = () => Object.fromEntries(fields.map((f) => {
    const text = box.querySelector(`#capacity-${f.key}`).value.trim();
    if (text === f.value) return [f.key, now[f.key]];
    if (f.key === "slots") return [f.key, /^\d{1,3}$/.test(text) ? Number(text) : NaN];
    const size = readSize(text);
    return [f.key, size ? Math.round(size.bytes / 1024 ** 2) * 1024 ** 2 : NaN];
  }));
  const paint = () => {
    box.querySelector("#capacity-error").textContent = "";
    if (!memory) return;
    const want = read();
    for (const key of ["job", "free"]) {
      const at = box.querySelector(`#capacity-${key}-is`);
      at.textContent = Number.isNaN(want[key]) ? T.size_bad : sizeSaid(want[key]);
      at.classList.toggle("bad", Number.isNaN(want[key]));
    }
    box.querySelector("#capacity-fit b").textContent = fmt(T.capacity_fit, Object.values(want).some(Number.isNaN) ? "–" : capacityFit(want, answer));
  };
  paint();
  box.querySelector("form").addEventListener("input", paint);
  box.querySelector("form").addEventListener("submit", (event) => { event.preventDefault(); runServerAdmin("save", { answer, want: read() }); });
  box.querySelector("#capacity-apply")?.addEventListener("click", () =>
    runServerAdmin("save", { answer, want: { slots: said.max_slots, job: said.max_job_memory_bytes, free: said.min_free_memory_bytes } }));
  box.querySelector("#capacity-undo")?.addEventListener("click", () => {
    const old = changeBefore(changes[0]);
    runServerAdmin("save", { answer, want: memory ? { slots: old.slots, job: old.job ?? now.job, free: old.free ?? now.free } : { slots: old.slots } });
  });
  return box;
}

/** Why these values cannot be: said before anything is sent. */
function capacityWrong(want, c) {
  if (!(want.slots >= 1 && want.slots <= c.local_max_slots)) return fmt(T.capacity_bad_slots, c.local_max_slots);
  const now = capacityNow(c);
  if (Number.isNaN(want.job) || Number.isNaN(want.free)) return T.size_bad;
  if (want.job === undefined || (want.job === now.job && want.free === now.free)) return "";
  const fits = (want.job === now.job || want.job >= c.least_job_memory_bytes) && (want.free === now.free || want.free >= c.least_free_memory_bytes)
    && want.job + want.free <= c.memory_total_bytes;
  return fits ? "" : fmt(T.capacity_bad_memory, bytes(c.least_job_memory_bytes), bytes(c.least_free_memory_bytes), bytes(c.memory_total_bytes));
}

async function runServerAdmin(action, edit) {
  const server = state?.servers.find((entry) => entry.name === selected);
  if (!server?.binding || adminBusy || server.stopped) return;
  const visible = () => selected === server.name && renderedAdmin === server.binding;
  const show = (message) => {
    if (visible()) $("server-admin-result").textContent = message;
  };
  adminBusy = true;
  renderServerAdmin(server);
  try {
    if (action === "cleanup") {
      const days = server.health?.machine?.maintenance?.temp_days;
      const text = fmt(atLeast(server.health?.version, "1.0.0") ? T.clean_beside : server.health?.machine?.maintenance ? T.worker_clean : T.admin_cleanup_confirm, serverName(server));
      if (!await ask({text, details: days ? fmt(T.temp_confirm, days) : undefined, ok:T.cleanup, danger:true}) || !visible()) return;
      const result = await adminCall(server, {action});
      const answer = result.data.answer;
      if (result.ok && answer?.errors) show(T.worker_partial);
      else if (result.ok) show([fmt(T.admin_cleanup_done, bytes(answer?.freed_bytes)), answer?.temp ? T.temp_started : ""].filter(Boolean).join(" "));
      else if (answer?.code === "JOBS_RUNNING") show(T.admin_cleanup_busy);
      else if (result.status === 0 || (result.data.status || result.status) >= 500) show(T.admin_unknown);
      else show(T.admin_unavailable);
      refresh();
      return;
    }
    const capacityAgain = async (message) => {
      const [current, past] = await Promise.all([adminCall(server, {action:"checks"}), adminCall(server, {action:"history"})]);
      if (!visible()) return;
      const answer = current.data.answer;
      if (!current.ok || !answer?.capacity || !answer.checks) { show(message || T.admin_unavailable); return; }
      $("server-admin-result").replaceChildren(capacityView(server, { ...answer, tasks: answer.tasks || [] }, past.ok ? past.data.answer?.changes || [] : [], message));
    };
    if (action === "capacity") { await capacityAgain(); return; }
    if (action === "save") {
      const { answer, want } = edit;
      const c = answer.capacity;
      const wrong = (text) => { const at = $("capacity-error"); if (visible() && at) at.textContent = text; };
      wrong("");
      const bad = capacityWrong(want, c);
      if (bad) { wrong(bad); return; }
      const changes = capacityChanges(capacityNow(c), want);
      if (!changes.length) { wrong(T.capacity_same); return; }
      if (want.job !== undefined) changes.push(fmt(T.capacity_fit, capacityFit(want, answer)));
      if (!await ask({text:fmt(T.capacity_confirm, serverName(server)), details:changes.join("\n"), ok:T.capacity_save}) || !visible()) return;
      const operation_id = Array.from(crypto.getRandomValues(new Uint8Array(16)), n => n.toString(16).padStart(2, "0")).join("");
      const command = {action:"slots", max_slots:want.slots, revision:c.revision, operation_id};
      if (want.job !== undefined) Object.assign(command, {max_job_memory_bytes:want.job, min_free_memory_bytes:want.free});
      const result = await adminCall(server, command);
      const status = result.data.status || result.status;
      const code = result.data.answer?.code;
      let saved = result.ok && result.data.answer?.change?.operation_id === operation_id;
      if (!saved && ![400,401,403,404,409].includes(status)) {
        // The answer was lost, not the edit: ask for it, never send it again.
        const past = await adminCall(server, {action:"history", operation_id});
        saved = past.ok && !!past.data.answer?.changes?.some(change => change.operation_id === operation_id);
        if (!saved) { wrong(T.admin_unknown); return; }
      }
      if (saved) await capacityAgain(T.capacity_saved);
      else wrong(status === 409 ? T.admin_conflict : code === "CAPACITY_BELOW_REPEAT" ? T.capacity_below_repeat : code === "CAPACITY_BELOW_APPS" ? T.capacity_below_apps
        : code === "CAPACITY_MEMORY_INVALID" ? fmt(T.capacity_bad_memory, bytes(c.least_job_memory_bytes), bytes(c.least_free_memory_bytes), bytes(c.memory_total_bytes)) : T.admin_unavailable);
      refresh();
      return;
    }
    const current = await adminCall(server, {action:"checks"});
    const answer = current.data.answer;
    if (!current.ok || !answer?.capacity || !answer.checks || !answer.recommendation || !visible()) { show(T.admin_unavailable); return; }
    const capacity = answer.capacity;
    const ceiling = capacity.local_max_slots;
    {
      const report = answer.checks;
      const advice = answer.recommendation;
      const worker = answer.worker;
      const week = worker?.week;
      const status = value => T.worker_status.split("|")[["healthy","warning","critical","insufficient_data","success","partial","failed","interrupted","running","never"].indexOf(value)] || "–";
      const details = [
        onWindows(server) ? "" : `${T.admin_docker} · ${report.docker_available ? T.admin_docker_ok : T.admin_docker_down}`,
        `${T.memory} · ${bytes(report.memory_available_bytes)}`,
        `${T.disk} · ${bytes(report.disk_free_bytes)}`,
        onWindows(server) && report.load1 == null ? "" : `${T.load} · ${report.load1 ?? "–"} / ${report.cpus ?? "–"}`,
        ceiling ? fmt(T.admin_ceiling, ceiling) : "",
        ...(week ? [
          [status(worker.status), ...(worker.findings || [])].join(" · "),
          fmt(T.worker_week, week.coverage_percent, week.slots_peak ?? "–", week.no_slots),
          fmt(T.worker_jobs, week.completed, week.application_failures, week.oom_killed, week.timeouts),
          fmt(T.worker_storage, bytes(worker.storage?.logs_bytes), bytes(worker.storage?.database_bytes), worker.storage?.days_to_minimum ?? "–"),
          week.suggested_max_slots ? fmt(T.worker_more, week.suggested_max_slots) :
            week.decision === "REVIEW_CAPACITY" ? T.worker_review : week.decision === "KEEP_CURRENT" ? T.worker_keep : T.worker_wait,
        ] : [advice.suggested_max_slots ? fmt(T.admin_suggested, advice.suggested_max_slots, advice.sample_size) : fmt(T.admin_no_suggestion, advice.sample_size)]),
      ].filter(Boolean);
      const list = document.createElement("ul");
      for (const text of details) {
        const entry = document.createElement("li");
        entry.textContent = text;
        list.append(entry);
      }
      $("server-admin-result").replaceChildren(list);
      if (worker?.maintenance) {
        const history = document.createElement("details");
        const title = document.createElement("summary");
        const last = worker.maintenance.last_success;
        title.textContent = fmt(T.worker_history, last ? when(last) : "–");
        history.append(title);
        for (const pass of worker.history || []) {
          const row = document.createElement("p");
          row.textContent = [when(pass.at), status(pass.status), fmt(T.worker_pass, pass.containers, pass.images, pass.logs, pass.errors),
            pass.untagged ? fmt(T.pass_untagged, pass.untagged) : "", pass.robot_files ? fmt(T.pass_robot_files, pass.robot_files) : "", bytes(pass.freed_bytes), pass.trigger === "low_disk" ? T.pass_low_disk : "", pass.temp ? `${T.temp}: ${tempText(pass.temp)}` : ""].filter(Boolean).join(" · ");
          history.append(row);
        }
        $("server-admin-result").append(history);
      }
      // The logs of other containers it cut (1.0.0).
      if (worker?.cuts?.length) {
        const cuts = document.createElement("details");
        const heading = document.createElement("summary");
        heading.textContent = fmt(T.cuts_title, when(worker.cuts[0].at));
        cuts.append(heading);
        for (const cut of worker.cuts) {
          const row = document.createElement("p");
          row.textContent = [when(cut.at), fmt(T.cut_line, cut.container, bytes(cut.before_bytes), bytes(cut.freed_bytes)), cut.kept ? T.cut_kept : ""].filter(Boolean).join(" · ");
          cuts.append(row);
        }
        $("server-admin-result").append(cuts);
      }
      return;
    }
  } finally {
    adminBusy = false;
    renderServerAdmin(state?.servers.find((entry) => entry.name === selected));
  }
}

for (const action of ["capacity", "checks", "cleanup"]) {
  $(`admin-${action}`).addEventListener("click", () => runServerAdmin(action));
}
