// A server's repeats, and one that goes to another server.
import { $, ask, clock, esc, fmt, openDialog, span } from "/ui/core.js";
import { age, atLeast, call, flash, labelChips, note, onWindows, outcome, serverName, shownName, stale, state,
  systemMark, T } from "/page/state.js";
import { PERMITS_SINCE } from "/page/server.js";
import { stoppedRepeats } from "/page/push.js";
import { permitFor, setPermits } from "/page/permits.js";
import { refresh, repeatSearch } from "/page/fleet.js";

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

export function repeatsCard(s) {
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
export function openMove(name, id) {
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

export function renderMoves() {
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
export async function moveAct(from, id, act) {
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
export function onElsewhere(name, r) {
  const pair = moveOf(name, r.id);
  return state.servers.filter((s) => s.name !== name && (s.repeats?.repeats || []).some((x) => x.state !== "paused"
    && ((r.job_key && x.job_key === r.job_key) || (pair && (x.id === pair.copy || x.id === pair.repeat))))).map(serverName).join(", ");
}
