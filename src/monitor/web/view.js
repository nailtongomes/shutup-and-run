"use strict";
// A client's view: the running jobs of one server, and what its link allows:
// a job's log, its screen (watched, or with control), cancelling it.
const PT = document.documentElement.dataset.lang === "pt";
const T = PT
  ? { jobs: "Tarefas em execução", none: "Nada em execução agora.", job: "Tarefa", key: "Chave", image: "Imagem", phase: "Fase", time: "Há", cpu: "CPU", mem: "Memória", log: "Ver log", close: "Fechar", log_of: "Log da tarefa {}", starting: "começando", running: "em execução", pull: "baixando {}", read: "lido há {}", silent: "o servidor não responde desde {}", unknown: "Este servidor não está mais disponível.", gone: "O link não vale mais. Peça um novo.", until: "Link válido até {}.", ended: "A tarefa terminou.", nolog: "(nada impresso ainda)", foot: "Atualiza a cada {} s.", readonly: "Somente leitura.", watch: "Ver tela", control: "Abrir tela", cancel: "Cancelar", confirm_cancel: "Cancelar a tarefa {}? Ela para agora e não volta.", cancelled: "Pedido de cancelamento enviado para a tarefa {}.", screen_open: "A tela da tarefa {} abriu numa aba.", screen_popup: "O navegador bloqueou a aba: permita pop-ups deste site e tente de novo.", watch_note: "A tela abre só para ver: mouse e teclado não chegam à tarefa." }
  : { jobs: "Running jobs", none: "Nothing is running now.", job: "Job", key: "Key", image: "Image", phase: "Phase", time: "For", cpu: "CPU", mem: "Memory", log: "View log", close: "Close", log_of: "Log of job {}", starting: "starting", running: "running", pull: "pulling {}", read: "read {} ago", silent: "the server has not answered since {}", unknown: "This server is no longer available.", gone: "This link is no longer valid. Ask for a new one.", until: "Link valid until {}.", ended: "The job ended.", nolog: "(nothing printed yet)", foot: "Refreshes every {} s.", readonly: "Read only.", watch: "Watch screen", control: "Open screen", cancel: "Cancel", confirm_cancel: "Cancel job {}? It stops now and does not come back.", cancelled: "Cancellation sent for job {}.", screen_open: "The screen of job {} opened in a tab.", screen_popup: "The browser blocked the tab: allow pop-ups for this site and try again.", watch_note: "The screen opens to watch only: the mouse and the keyboard do not reach the job." };
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const fmt = (s, ...a) => a.reduce((t, v) => t.replace("{}", v), s);
const span = (secs) => { secs = Math.max(0, Math.round(secs)); if (secs < 60) return secs + " s"; if (secs < 3600) return Math.floor(secs / 60) + " min"; return Math.floor(secs / 3600) + " h " + Math.floor((secs % 3600) / 60) + " min"; };
const bytes = (n) => { if (n == null) return "–"; const u = ["B", "KiB", "MiB", "GiB"]; let i = 0; while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; } return n.toFixed(i ? 1 : 0) + " " + u[i]; };
const when = (unix) => new Date(unix * 1000).toLocaleString(PT ? "pt-BR" : "en");
$("jobs-title").textContent = T.jobs;
$("log-close").textContent = T.close;
let open = null;
let pollSecs = 15;
let can = { logs: true };
const say = (text, bad) => { const f = $("flash"); f.hidden = !text; f.className = "flash " + (bad ? "bad" : "ok"); f.textContent = text; };

async function state() {
  const r = await fetch("/view/api/state", { cache: "no-store" });
  if (r.status === 401) { $("jobs").innerHTML = `<p class="bad">${esc(T.gone)}</p>`; $("log-card").hidden = true; open = null; return false; }
  if (!r.ok) return true;
  const s = await r.json();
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
    : `<span class="dot bad"></span> ${esc(fmt(T.silent, s.ok_at ? when(s.ok_at) : "–"))}`;
  if (!s.jobs.length) { $("jobs").innerHTML = `<p class="muted">${esc(T.none)}</p>`; return true; }
  let out = `<div class="table-wrap"><table><thead><tr><th></th><th>${T.job}</th><th>${T.key}</th><th>${T.image}</th><th>${T.phase}</th><th>${T.time}</th><th>${T.cpu}</th><th>${T.mem}</th></tr></thead><tbody>`;
  for (const j of s.jobs) {
    let phase = j.phase === "starting" ? T.starting : j.phase === "running" ? T.running : j.phase;
    if (j.pull_total_bytes) phase += " · " + fmt(T.pull, Math.round((100 * (j.pull_done_bytes || 0)) / j.pull_total_bytes) + "%");
    const id = esc(j.id);
    const buttons = [
      can.logs ? `<button type="button" class="small" data-log="${id}">${esc(T.log)}</button>` : "",
      screen ? `<button type="button" class="small" data-screen="${id}">${esc(can.control ? T.control : T.watch)}</button>` : "",
      can.cancel ? `<button type="button" class="small danger" data-cancel="${id}">${esc(T.cancel)}</button>` : "",
    ].filter(Boolean).join(" ");
    out += `<tr><td class="actions">${buttons}</td><td class="mono" title="${esc(j.id)}">${esc(String(j.id).slice(0, 12))}</td><td class="mono">${esc(j.job_key ?? "–")}</td>
      <td class="mono">${esc(j.image)}</td><td>${esc(phase)}</td><td>${j.started_at ? esc(span(s.now - j.started_at)) : "–"}</td>
      <td>${j.cpu_ms != null ? esc((j.cpu_ms / 1000).toFixed(1) + " s") : "–"}</td><td>${esc(bytes(j.memory_peak_bytes))}</td></tr>`;
  }
  $("jobs").innerHTML = out + "</tbody></table></div>";
  return true;
}

async function log() {
  if (!open) return;
  const r = await fetch("/view/api/log/" + encodeURIComponent(open), { cache: "no-store" });
  if (r.status === 404) { $("log").textContent = T.ended; open = null; return; }
  if (!r.ok) return;
  const d = await r.json();
  const lines = Array.isArray(d.logs) ? d.logs.join("\n") : d.logs || T.nolog;
  const pre = $("log");
  const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 8;
  pre.textContent = lines;
  if (atEnd) pre.scrollTop = pre.scrollHeight;
}

async function post(path, body) {
  const r = await fetch(path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  const d = await r.json().catch(() => ({}));
  if (r.status === 401) { say(T.gone, true); return null; }
  if (!r.ok || d.ok === false) { say(d.error || r.statusText, true); return null; }
  return d;
}

$("jobs").addEventListener("click", async (e) => {
  const screenId = e.target.closest("[data-screen]")?.dataset.screen;
  const cancelId = e.target.closest("[data-cancel]")?.dataset.cancel;
  if (screenId) {
    // Opened now, in the click, or the browser blocks it; its address comes after.
    const tab = window.open("about:blank", "_blank");
    if (tab) tab.opener = null;
    const d = await post("/view/api/screen", { id: screenId });
    if (!d) { if (tab) tab.close(); return; }
    if (tab) { tab.location.href = d.url; say(fmt(T.screen_open, screenId.slice(0, 12))); } else say(T.screen_popup, true);
    return;
  }
  if (cancelId) {
    if (!confirm(fmt(T.confirm_cancel, cancelId.slice(0, 12)))) return;
    if (await post("/view/api/cancel", { id: cancelId })) { say(fmt(T.cancelled, cancelId.slice(0, 12))); setTimeout(() => state().catch(() => {}), 1500); }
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

(async function loop() {
  const again = await state().catch(() => true);
  if (again) setTimeout(loop, pollSecs * 1000);
})();
setInterval(() => log().catch(() => {}), 5000);
