// A client's view: the running jobs of one server, and what its link allows:
// a job's log, its screen (watched, or with control), cancelling it; and
// what comes next (0.2.68): its repeats, when each starts again, its slots.
import { $, ask, bytes, esc, every, fill, fmt, notify, request, span, store, texts, when } from "/ui/core.js";

const T = texts("view");
fill(T);
let open = null;
let pollSecs = 15;
let can = { logs: true };
let gone = false;
// The panel's clock less this browser's, from the last answer: the
// countdowns run on the panel's time.
let skew = 0;
let serverName = "";
// The jobs last listed, id → name: a browser notice when one comes or goes.
let listed = null;
const panelNow = () => Date.now() / 1000 + skew;
const hm = (unix) => new Date(unix * 1000).toLocaleTimeString(document.documentElement.lang, { hour: "2-digit", minute: "2-digit" });
const nameOf = (j) => j.label || j.job_key || String(j.id ?? "").slice(0, 12);

// The link was revoked or ran out: nothing more to ask.
function lost() {
  gone = true;
  document.title = serverName || document.title;
  upcoming(null, []);
  $("jobs").innerHTML = `<p class="bad">${esc(T.gone)}</p>`;
  $("log-card").hidden = true;
  open = null;
}

async function state() {
  const r = await request("/view/api/state");
  if (r.status === 401) { lost(); return false; }
  // Its server changed: nothing shows until the owner confirms the link.
  if (r.status === 409) {
    $("status").textContent = "";
    upcoming(null, []);
    $("jobs").innerHTML = `<p class="warn">${esc(T.paused)}</p>`;
    $("log-card").hidden = true;
    open = null;
    return true;
  }
  // No answer from the panel (a phone off its network): say so, keep the
  // jobs last shown, and try again on the next turn (0.2.62).
  if (r.status === 0) {
    $("status").innerHTML = `<span class="dot bad"></span> ${esc(T.offline)}`;
    return true;
  }
  if (!r.ok) return true;
  const s = r.data;
  skew = s.now - Date.now() / 1000;
  serverName = s.server;
  $("server").textContent = s.server;
  pollSecs = s.poll_secs || 15;
  can = s.can || { logs: true };
  const screen = s.screen && can.screen;
  const acts = can.control || can.cancel;
  $("foot").textContent = fmt(T.foot, pollSecs) + (acts ? "" : " " + T.readonly) + (screen && !can.control ? " " + T.watch_note : "") + (s.expires ? " " + fmt(T.until, when(s.expires)) : "");
  if (!s.known) { $("status").textContent = ""; $("jobs").innerHTML = `<p class="muted">${esc(T.unknown)}</p>`; upcoming(null, []); return true; }
  $("status").innerHTML = s.answers
    ? `<span class="dot ok"></span> ${esc(fmt(T.read, span(s.now - s.checked_at)))}`
    : `<span class="dot bad"></span> ${esc(fmt(T.silent, when(s.ok_at)))}`;
  alerts(s.jobs);
  const repeats = s.upcoming?.repeats || [];
  upcoming(s.upcoming, s.jobs);
  if (!s.jobs.length) { $("jobs").innerHTML = `<p class="muted">${esc(T.none)}</p>`; return true; }
  // Its name, phase, time and use; the actions last (0.3.9: no image, and
  // its id only as the name's tip).
  let out = `<div class="table-wrap"><table class="cards"><thead><tr><th>${esc(T.name)}</th><th>${esc(T.phase)}</th><th>${esc(T.time)}</th><th>${esc(T.cpu)}</th><th>${esc(T.mem)}</th><th>${esc(T.actions)}</th></tr></thead><tbody>`;
  for (const j of s.jobs) {
    let phase = j.phase === "starting" ? T.starting : j.phase === "running" ? T.running : j.phase;
    if (j.pull_total_bytes) phase += " · " + fmt(T.pull, Math.round((100 * (j.pull_done_bytes || 0)) / j.pull_total_bytes) + "%");
    const id = esc(j.id);
    // A screen only once it runs: not while it starts or its image downloads.
    const live = j.phase !== "starting" && !j.pull_total_bytes;
    const buttons = [
      can.logs ? `<button type="button" class="small" data-log="${id}" data-name="${esc(nameOf(j))}">${esc(T.log)}</button>` : "",
      screen && live ? `<button type="button" class="small" data-screen="${id}" data-name="${esc(nameOf(j))}">${esc(can.control ? T.control : T.watch)}</button>` : "",
      can.cancel ? `<button type="button" class="small danger" data-cancel="${id}" data-name="${esc(nameOf(j))}">${esc(T.cancel)}</button>` : "",
    ].filter(Boolean).join(" ");
    const l = (key) => `data-label="${esc(T[key])}"`;
    // Its name (0.2.67): COMPUTERNAME of its env, else its job_key.
    let name = j.label ? `<b>${esc(j.label)}</b>${j.job_key ? `<div class="muted small mono">${esc(j.job_key)}</div>` : ""}` : `<span class="mono">${esc(j.job_key ?? String(j.id ?? "").slice(0, 12))}</span>`;
    // A run of a repeat (0.2.68): it comes back by itself.
    const rep = repeats.find((x) => x.job && x.job === j.id);
    if (rep) name += `<div class="small muted">${esc(fmt(T.repeats_every, every_(rep), rep.runs_today ?? "–"))}</div>`;
    out += `<tr><td ${l("name")} title="${id}"><div>${name}</div></td><td ${l("phase")}>${esc(phase)}</td><td ${l("time")}>${j.started_at ? esc(span(s.now - j.started_at)) : "–"}</td>
      <td ${l("cpu")}>${j.cpu_ms != null ? esc((j.cpu_ms / 1000).toFixed(1) + " s") : "–"}</td><td ${l("mem")}>${esc(bytes(j.memory_peak_bytes))}</td><td class="actions">${buttons}</td></tr>`;
  }
  $("jobs").innerHTML = out + "</tbody></table></div>";
  return true;
}

/** "5 min", or "5 min; 23–04 h, 15 min" with a night, or a schedule (0.3.1). */
function every_(r) {
  const m = (secs) => (secs >= 3600 && secs % 3600 === 0 ? `${secs / 3600} h` : secs >= 60 ? `${Math.round(secs / 60)} min` : `${secs} s`);
  if (r.cron) return fmt(T.every_cron, r.cron);
  if (!r.after_secs) return "–";
  return r.night_hours && r.night_after_secs ? fmt(T.every_night, m(r.after_secs), r.night_hours, m(r.night_after_secs)) : m(r.after_secs);
}

/** When a repeat starts again, as words; `data-at` counts down by itself. */
function nextOf(r) {
  switch (r.state) {
    case "running": return esc(T.next_running);
    case "ended": return esc(T.next_soon);
    case "waiting": return esc(T.next_slot);
    case "yielding": return esc(T.next_yield);
    case "lent": return esc(T.next_lent);
    case "interval": return r.next_at ? `<span data-at="${r.next_at}"></span>` : "–";
    default: return "–";
  }
}

function stateOf(r) {
  if (r.state === "waiting") return esc(r.place ? fmt(T.st_waiting_place, r.place) : T.st_waiting);
  return esc(T["st_" + r.state] || r.state);
}

/** The summary line, the pause, and the card of what comes next. */
function upcoming(u, jobs) {
  $("pause").hidden = !u?.draining;
  const card = $("upcoming-card");
  if (!u) { card.hidden = true; $("upcoming").innerHTML = ""; $("summary").textContent = ""; tick(); return; }
  const reps = u.repeats || [];
  const nexts = reps.filter((r) => r.state === "interval" && r.next_at).map((r) => r.next_at);
  const parts = [fmt(T.sum_running, jobs.length)];
  if (u.repeats_waiting) parts.push(fmt(T.sum_waiting, u.repeats_waiting));
  if (nexts.length) parts.push(fmt(T.sum_next, hm(Math.min(...nexts))));
  if (u.slots_total) parts.push(fmt(T.sum_slots, u.slots_used ?? 0, u.slots_total));
  $("summary").textContent = parts.join(" · ");
  card.hidden = !reps.length;
  if (!reps.length) { $("upcoming").innerHTML = ""; tick(); return; }
  // Soonest first: running, owed a slot, then by when.
  const rank = { running: 0, ended: 1, waiting: 2, lent: 3, yielding: 4, interval: 5 };
  const sorted = [...reps].sort((a, b) => (rank[a.state] ?? 9) - (rank[b.state] ?? 9) || (a.place ?? 0) - (b.place ?? 0) || (a.next_at ?? 0) - (b.next_at ?? 0));
  const l = (key) => `data-label="${esc(T[key])}"`;
  let out = `<div class="table-wrap"><table class="cards"><thead><tr><th>${esc(T.name)}</th><th>${esc(T.u_state)}</th><th>${esc(T.u_next)}</th><th>${esc(T.u_every)}</th><th>${esc(T.u_runs)}</th>${can.advance ? "<th></th>" : ""}</tr></thead><tbody>`;
  for (const r of sorted) {
    const name = r.label ? `<b>${esc(r.label)}</b>${r.job_key ? `<div class="muted small mono">${esc(r.job_key)}</div>` : ""}` : `<span class="mono">${esc(r.job_key ?? "–")}</span>`;
    out += `<tr><td ${l("name")}><div>${name}</div></td><td ${l("u_state")}>${stateOf(r)}</td><td ${l("u_next")}>${nextOf(r)}</td><td ${l("u_every")}>${esc(every_(r))}</td><td ${l("u_runs")}>${esc(r.runs_today ?? "–")}</td>${can.advance ? `<td class="actions">${r.ref && (r.state === "interval" || r.state === "yielding") ? `<button type="button" class="small" data-advance="${esc(r.ref)}" data-name="${esc(r.label || r.job_key || "")}">${esc(T.advance)}</button>` : ""}</td>` : ""}</tr>`;
  }
  $("upcoming").innerHTML = out + "</tbody></table></div>";
  tick();
}

/** Every second: the countdowns, and the tab's title with the soonest. */
function tick() {
  const now = panelNow();
  let soonest = null;
  for (const el of document.querySelectorAll("[data-at]")) {
    const at = Number(el.dataset.at);
    const left = at - now;
    el.textContent = left > 0 ? fmt(T.in_at, span(left), hm(at)) : T.next_soon;
    if (left > 0 && (soonest == null || left < soonest)) soonest = left;
  }
  if (gone || !serverName) return;
  document.title = soonest != null ? fmt(T.title_next, span(soonest), serverName) : serverName;
}
setInterval(tick, 1000);

/** A browser notice when a job comes or leaves the list, if asked for. */
function alerts(jobs) {
  const now = new Map(jobs.map((j) => [j.id, nameOf(j)]));
  const on = store.get("view.alerts") === "1" && "Notification" in window && Notification.permission === "granted";
  if (listed && on) {
    const say = (text) => { try { new Notification(text, { body: serverName, tag: "view-" + text }); } catch (_) { /* not shown */ } };
    for (const [id, name] of now) if (!listed.has(id)) say(fmt(T.n_started, name));
    for (const [id, name] of listed) if (!now.has(id)) say(fmt(T.n_left, name));
  }
  listed = now;
}

if ("Notification" in window) {
  $("alerts-wrap").hidden = false;
  $("alerts").checked = store.get("view.alerts") === "1" && Notification.permission === "granted";
  $("alerts").addEventListener("change", async (e) => {
    if (!e.target.checked) { store.set("view.alerts", null); return; }
    const permission = await Notification.requestPermission();
    if (permission !== "granted") { e.target.checked = false; notify(T.alerts_denied, "warn"); return; }
    store.set("view.alerts", "1");
    notify(T.alerts_on);
  });
}

async function log() {
  if (!open || gone) return;
  const r = await request("/view/api/log/" + encodeURIComponent(open));
  if (r.status === 401) { lost(); return; }
  if (r.status === 404 || r.status === 409) { $("log").textContent = r.status === 409 ? T.paused : T.ended; open = null; return; }
  if (!r.ok) return;
  const d = r.data;
  const lines = Array.isArray(d.logs) ? d.logs.join("\n") : d.logs || T.nolog;
  const pre = $("log");
  const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 8;
  pre.textContent = lines;
  if (atEnd) pre.scrollTop = pre.scrollHeight;
}

async function post(path, body) {
  const r = await request(path, { body });
  if (r.status === 401) { notify(T.gone, "bad"); lost(); return null; }
  if (r.status === 409 && r.data.paused) { notify(T.paused, "warn"); state(); return null; }
  if (!r.ok) { notify(r.data.error, "bad"); return null; }
  return r.data;
}

$("jobs").addEventListener("click", async (e) => {
  const screenId = e.target.closest("[data-screen]")?.dataset.screen;
  const cancelId = e.target.closest("[data-cancel]")?.dataset.cancel;
  if (screenId) {
    // Opened now, in the click, or the browser blocks it; its address comes after.
    const tab = window.open("about:blank", "_blank");
    if (tab) tab.opener = null;
    const d = await post("/view/api/screen", { id: screenId });
    if (!d) { tab?.close(); return; }
    if (tab) { tab.location.href = d.url; notify(fmt(T.screen_open, e.target.closest("[data-screen]").dataset.name || screenId.slice(0, 12))); } else notify(T.screen_popup, "warn");
    return;
  }
  if (cancelId) {
    const short = e.target.closest("[data-cancel]").dataset.name || cancelId.slice(0, 12);
    if (!(await ask({ text: fmt(T.confirm_cancel, short), ok: T.do_cancel, cancel: T.keep, danger: true }))) return;
    if (await post("/view/api/cancel", { id: cancelId })) { notify(fmt(T.cancelled, short)); setTimeout(state, 1500); }
    return;
  }
  const id = e.target.closest("[data-log]")?.dataset.log;
  if (!id) return;
  open = id;
  $("log-title").textContent = fmt(T.log_of, e.target.closest("[data-log]").dataset.name || id.slice(0, 12));
  $("log").textContent = "…";
  $("log-card").hidden = false;
  // On a phone it opens below what comes next: go there (0.3.9).
  $("log-card").scrollIntoView({ block: "start", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth" });
  $("log-close").focus({ preventScroll: true });
  log();
});
// Start a repeat early (0.3.0): its wait ends and it takes the next free
// slot; nothing that runs is stopped.
$("upcoming").addEventListener("click", async (e) => {
  const el = e.target.closest("[data-advance]");
  if (!el) return;
  const name = el.dataset.name || "–";
  if (!(await ask({ text: fmt(T.confirm_advance, name), ok: T.advance, cancel: T.keep }))) return;
  el.disabled = true;
  if (await post("/view/api/advance", { ref: el.dataset.advance })) { notify(fmt(T.advanced, name)); setTimeout(state, 1500); } else el.disabled = false;
});
$("log-close").addEventListener("click", () => { open = null; $("log-card").hidden = true; });

every(async () => { if (!gone) await state(); }, () => pollSecs);
every(log, 5);
