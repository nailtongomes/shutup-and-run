// A job's log.
import { $, ask, esc, fmt, openDialog } from "/ui/core.js";
import { call, download, endHint, outcome, selected, state, T } from "/page/state.js";
import { takeScreen } from "/page/desktop.js";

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
export async function openLog(id, server, quiet) {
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
