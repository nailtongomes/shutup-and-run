// A client's view: the running jobs of one server, and what its link allows:
// a job's log, its screen (watched, or with control), cancelling it.
import { $, ask, bytes, esc, every, fill, fmt, notify, request, span, texts, when } from "/ui/core.js";

const T = texts("view");
fill(T);
let open = null;
let pollSecs = 15;
let can = { logs: true };
let gone = false;

// The link was revoked or ran out: nothing more to ask.
function lost() {
  gone = true;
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
  document.title = s.server;
  $("server").textContent = s.server;
  pollSecs = s.poll_secs || 15;
  can = s.can || { logs: true };
  const screen = s.screen && can.screen;
  const acts = can.control || can.cancel;
  $("foot").textContent = fmt(T.foot, pollSecs) + (acts ? "" : " " + T.readonly) + (screen && !can.control ? " " + T.watch_note : "") + (s.expires ? " " + fmt(T.until, when(s.expires)) : "");
  if (!s.known) { $("status").textContent = ""; $("jobs").innerHTML = `<p class="muted">${esc(T.unknown)}</p>`; return true; }
  $("status").innerHTML = s.answers
    ? `<span class="dot ok"></span> ${esc(fmt(T.read, span(s.now - s.checked_at)))}`
    : `<span class="dot bad"></span> ${esc(fmt(T.silent, when(s.ok_at)))}`;
  if (!s.jobs.length) { $("jobs").innerHTML = `<p class="muted">${esc(T.none)}</p>`; return true; }
  let out = `<div class="table-wrap"><table class="cards"><thead><tr><th></th><th>${esc(T.name)}</th><th>${esc(T.job)}</th><th>${esc(T.image)}</th><th>${esc(T.phase)}</th><th>${esc(T.time)}</th><th>${esc(T.cpu)}</th><th>${esc(T.mem)}</th></tr></thead><tbody>`;
  for (const j of s.jobs) {
    let phase = j.phase === "starting" ? T.starting : j.phase === "running" ? T.running : j.phase;
    if (j.pull_total_bytes) phase += " · " + fmt(T.pull, Math.round((100 * (j.pull_done_bytes || 0)) / j.pull_total_bytes) + "%");
    const id = esc(j.id);
    const buttons = [
      can.logs ? `<button type="button" class="small" data-log="${id}">${esc(T.log)}</button>` : "",
      screen ? `<button type="button" class="small" data-screen="${id}">${esc(can.control ? T.control : T.watch)}</button>` : "",
      can.cancel ? `<button type="button" class="small danger" data-cancel="${id}">${esc(T.cancel)}</button>` : "",
    ].filter(Boolean).join(" ");
    const l = (key) => `data-label="${esc(T[key])}"`;
    // Its name (0.2.67): COMPUTERNAME of its env, else its job_key.
    const name = j.label ? `<b>${esc(j.label)}</b>${j.job_key ? `<div class="muted small mono">${esc(j.job_key)}</div>` : ""}` : `<span class="mono">${esc(j.job_key ?? "–")}</span>`;
    out += `<tr><td class="actions">${buttons}</td><td ${l("name")}>${name}</td><td class="mono" ${l("job")} title="${id}">${esc(String(j.id).slice(0, 12))}</td>
      <td class="mono" ${l("image")}>${esc(j.image)}</td><td ${l("phase")}>${esc(phase)}</td><td ${l("time")}>${j.started_at ? esc(span(s.now - j.started_at)) : "–"}</td>
      <td ${l("cpu")}>${j.cpu_ms != null ? esc((j.cpu_ms / 1000).toFixed(1) + " s") : "–"}</td><td ${l("mem")}>${esc(bytes(j.memory_peak_bytes))}</td></tr>`;
  }
  $("jobs").innerHTML = out + "</tbody></table></div>";
  return true;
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
  if (r.status === 409) { notify(T.paused, "warn"); state(); return null; }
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
    if (tab) { tab.location.href = d.url; notify(fmt(T.screen_open, screenId.slice(0, 12))); } else notify(T.screen_popup, "warn");
    return;
  }
  if (cancelId) {
    const short = cancelId.slice(0, 12);
    if (!(await ask({ text: fmt(T.confirm_cancel, short), ok: T.do_cancel, cancel: T.keep, danger: true }))) return;
    if (await post("/view/api/cancel", { id: cancelId })) { notify(fmt(T.cancelled, short)); setTimeout(state, 1500); }
    return;
  }
  const id = e.target.closest("[data-log]")?.dataset.log;
  if (!id) return;
  open = id;
  $("log-title").textContent = fmt(T.log_of, id.slice(0, 12));
  $("log").textContent = "…";
  $("log-card").hidden = false;
  log();
});
$("log-close").addEventListener("click", () => { open = null; $("log-card").hidden = true; });

every(async () => { if (!gone) await state(); }, () => pollSecs);
every(log, 5);
