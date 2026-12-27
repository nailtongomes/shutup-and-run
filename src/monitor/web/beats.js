// Signs of life (0.2.65): which script, on which machine, was heard last
// and when, by event, and who went quiet. The signs come to the public
// /beat from scripts the panel does not run; this page only reads them,
// removes one, and turns the beats link (/b/SECRET) on, off or anew.
import { $, ask, esc, every, fill, fmt, notify, onUnauthorized, request, store, texts, when } from "/ui/core.js";

const T = texts("beats");
fill(T);
onUnauthorized(() => location.assign("/login?to=/beats"));

let data = null;

async function call(path, body) {
  const r = await request(path, { body });
  if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); return null; }
  return r.data;
}

/** "2 days ago", "3h 05m ago", "40s ago". */
function ago(secs) {
  secs = Math.max(0, Math.round(secs));
  if (secs >= 2 * 86400) return fmt(T.days_ago, Math.floor(secs / 86400));
  const h = Math.floor(secs / 3600), m = Math.floor((secs % 3600) / 60);
  return fmt(T.ago, h ? `${h}h ${String(m).padStart(2, "0")}m` : m ? `${m}m` : `${secs}s`);
}
/** A time of today as its hour, any other with its date. */
function short(unix) {
  const d = new Date(unix * 1000);
  const today = new Date().toDateString() === d.toDateString();
  return today ? d.toLocaleTimeString(document.documentElement.lang, { hour: "2-digit", minute: "2-digit" }) : when(unix);
}
function interval(secs) {
  if (secs == null) return `<span class="muted">${esc(T.learning)}</span>`;
  const text = secs >= 86400 ? `${Math.round(secs / 86400)}d` : secs >= 3600 ? `${Math.round(secs / 3600)}h` : secs >= 60 ? `${Math.round(secs / 60)}m` : `${secs}s`;
  return esc(fmt(T.usual, text));
}
const STATE = { ok: "ok", late: "warn", silent: "bad", failed: "bad" };
const okMark = (ok) => (ok === true ? " ✓" : ok === false ? " ✗" : "");

const byName = new Intl.Collator(document.documentElement.lang, { numeric: true, sensitivity: "base" });
function paint() {
  if (!data) return;
  const q = $("filter").value.trim().toLowerCase();
  const list = data.beats.filter((b) => !q || `${b.script} ${b.machine}`.toLowerCase().includes(q));
  // By name, so the scripts of one prefix stand together (0.3.11); else as
  // the panel gives them, the ones in trouble first.
  if ($("order").value === "name") list.sort((a, b) => byName.compare(a.script, b.script) || byName.compare(a.machine, b.machine));
  const n = (s) => data.beats.filter((b) => b.state === s).length;
  $("counts").innerHTML = ["ok", "late", "silent", "failed"].filter((s) => n(s))
    .map((s) => `<span class="${STATE[s]}">${esc(T["s_" + s])}: ${n(s)}</span>`).join(" · ");
  if (!list.length) { $("beats").innerHTML = `<p class="muted">${esc(data.beats.length ? T.no_match : T.none)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr><th>${esc(T.c_script)}</th><th>${esc(T.c_last)}</th><th>${esc(T.c_events)}</th><th>${esc(T.c_state)}</th><th>${esc(T.c_from)}</th><th></th></tr></thead><tbody>`;
  for (const b of list) {
    const events = Object.entries(b.events).sort((x, y) => y[1].at - x[1].at)
      .map(([name, e]) => `<span class="mono">${esc(name)}</span> ${esc(short(e.at))}${e.count != null ? ` (${esc(e.count)})` : ""}${okMark(e.ok)}`).join("<br>");
    const recent = b.recent.slice().reverse()
      .map((r) => `${esc(when(r.at))} · <span class="mono">${esc(r.event)}</span>${r.count != null ? ` (${esc(r.count)})` : ""}${okMark(r.ok)}`).join("<br>");
    out += `<tr><td><strong>${esc(b.script)}</strong> <span class="muted">(${esc(b.machine)})</span><br><span class="small muted">${esc(fmt(T.since, when(b.first_at)))}</span></td>
      <td>${esc(short(b.last_at))}<br><span class="small muted">${esc(ago(b.silent_secs))}</span>
        <details class="small"><summary>${esc(fmt(T.recent, b.recent.length))}</summary>${recent}</details></td>
      <td class="small">${events}</td>
      <td><span class="${STATE[b.state] || "muted"}">${esc(T["s_" + b.state] || b.state)}</span><br><span class="small">${interval(b.usual_secs)}</span></td>
      <td class="mono small">${esc(b.from)}</td>
      <td class="actions"><button type="button" class="small danger" data-script="${esc(b.script)}" data-machine="${esc(b.machine)}">${esc(T.remove)}</button></td></tr>`;
  }
  $("beats").innerHTML = out + "</tbody></table></div>";
}

function paintLink(link) {
  $("link-on").hidden = !link.on;
  $("link-off-box").hidden = link.on;
  if (link.on) $("link-url").value = location.origin + link.path;
}

function paintHow(limits) {
  const url = `${location.origin}/beat`;
  const lines = [
    ["Linux, container (curl)", `curl -fsS -m 10 "${url}?script=MY-SCRIPT&machine=$(hostname)&event=done&count=12&ok=true"`],
    ["Windows (PowerShell)", `Invoke-RestMethod -TimeoutSec 10 "${url}?script=MY-SCRIPT&machine=$env:COMPUTERNAME&event=done&count=12&ok=true"`],
    ["Python", `import socket, urllib.parse, urllib.request\nurllib.request.urlopen("${url}?" + urllib.parse.urlencode({"script": "MY-SCRIPT", "machine": socket.gethostname(), "event": "done", "count": 12}), timeout=10)`],
    ["JSON (n8n, HTTP Request)", `POST ${url}\n{"script": "MY-SCRIPT", "machine": "PC-01", "event": "done", "count": 12, "ok": true}`],
  ];
  $("how").innerHTML = lines.map(([title, line], i) => `<p class="small"><strong>${esc(title)}</strong></p>
    <pre class="mono small wrap">${esc(line)}</pre><p><button type="button" class="small" data-copy="${i}">${esc(T.copy)}</button></p>`).join("");
  $("how").dataset.lines = JSON.stringify(lines.map((l) => l[1]));
  $("limits").textContent = fmt(T.limits, limits.per_minute, limits.min_gap_secs, limits.new_per_hour, limits.max_sources, limits.purge_days);
}

async function load() {
  const d = await call("/api/web/beats");
  if (!d) return;
  const first = !data;
  data = d;
  $("lead").textContent = fmt(T.lead, d.limits.purge_days);
  paint();
  paintLink(d.link);
  if (first) paintHow(d.limits);
}

$("order").value = store.get("monitor.beats.order") === "state" ? "state" : "name";
$("order").addEventListener("change", (e) => { store.set("monitor.beats.order", e.target.value); paint(); });
$("filter").addEventListener("input", paint);
$("beats").addEventListener("click", async (e) => {
  const el = e.target.closest("button[data-script]");
  if (!el) return;
  const { script, machine } = el.dataset;
  if (!(await ask({ text: fmt(T.confirm_remove, script, machine), ok: T.remove, danger: true }))) return;
  if (await call("/api/web/beats/remove", { script, machine })) { notify(fmt(T.removed, script, machine)); load(); }
});
$("how").addEventListener("click", async (e) => {
  const i = e.target.closest("button[data-copy]")?.dataset.copy;
  if (i == null) return;
  const line = JSON.parse($("how").dataset.lines)[Number(i)];
  try { await navigator.clipboard.writeText(line); notify(T.copied); } catch { notify(T.copy_failed, "warn"); }
});
async function link(body, path = "/api/web/beats/link") {
  const d = await call(path, body);
  if (d) paintLink(d.link);
  return d;
}
$("link-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("link-url").value); notify(T.copied); } catch { $("link-url").select(); }
});
$("link-on-btn").addEventListener("click", async () => {
  if (!(await ask({ text: T.confirm_on, ok: T.turn_on }))) return;
  link({ on: true });
});
$("link-off").addEventListener("click", () => link({ on: false }));
$("link-rotate").addEventListener("click", async () => {
  if (!(await ask({ text: T.confirm_rotate, ok: T.rotate, danger: true }))) return;
  if (await link({}, "/api/web/beats/link/rotate")) notify(T.rotated);
});
every(load, 15);
