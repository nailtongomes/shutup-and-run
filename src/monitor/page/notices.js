// The browser's notices, and what the monitor noticed.
import { $, ask, bytes, esc, fmt, iso, span, store } from "/ui/core.js";
import { call, codeTitle, flash, isBad, outcome, state, T } from "/page/state.js";
import { openLog } from "/page/log.js";
import { cleanupButton, refresh, selectServer } from "/page/fleet.js";

// ---- alerts: the browser's own notifications, when the person turns them on

let alertWas = null;
let endedSeen = {};
export function alertsOn() { return store.get("monitor.notify") === "1" && "Notification" in window && Notification.permission === "granted"; }
export function paintNotify() { $("notify").textContent = alertsOn() ? T.notify_on : T.notify_off; }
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
export function alerts() {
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

export const DISK_CODE = "OBSERVE_DISK_RUNNING_OUT";
export const SEV = { critical: "bad", warning: "warn", notice: "muted" };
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
export function findingWhere(f) {
  const place = f.server ? f.server : f.relay ? `${T.observe_relay} ${f.relay}` : T.observe_panel;
  const job = f.job ? ` · ${T.observe_job} ${String(f.job).slice(0, 12)}` : "";
  return place + (f.family ? ` · ${f.family}` : "") + job;
}
export function renderObserve() {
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
