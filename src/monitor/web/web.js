// The administrator's page of client links and of the access log.
import { $, LANG, ask, esc, every, fill, fmt, notify, onUnauthorized, request, store, texts, when } from "/ui/core.js";

const T = texts("web");
fill(T);
onUnauthorized(() => location.assign("/login?to=/web"));
const PERMS = ["logs", "screen", "control", "cancel", "upcoming", "advance", "rerun"];
const newCan = () => Object.fromEntries(PERMS.map((p) => [p, document.querySelector(`[data-new="${p}"]`).checked]));

/** The answer's body, or null after saying what went wrong. */
async function call(path, body) {
  const r = await request(path, { body });
  if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); return null; }
  return r.data;
}

// For the invitation: the client's name of the link just made.
let madeFor = "";
function showLink(path, label) {
  madeFor = label || "";
  $("made").hidden = false;
  $("made-link").value = location.origin + path;
  $("made-link").select();
}

async function links() {
  const d = await call("/api/web/shares");
  if (!d) return;
  const sel = $("server");
  const chosen = sel.value;
  sel.innerHTML = d.servers.map((s) => `<option>${esc(s)}</option>`).join("");
  if (chosen) sel.value = chosen;
  $("no-screen").hidden = d.screen !== false;
  shares = d.shares;
  paintRevokeServer();
  // After an update or a restore, what waits for Confirm, at a glance.
  const paused = d.shares.filter((s) => s.state === "paused").length;
  $("paused-n").hidden = !paused;
  $("paused-n").textContent = fmt(T.paused_n, paused);
  if (!d.shares.length) { $("links").innerHTML = `<p class="muted">${esc(T.none)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr><th>${esc(T.c_label)}</th><th>${esc(T.c_shows)}</th><th>${esc(T.c_created)}</th><th>${esc(T.c_expires)}</th><th>${esc(T.c_seen)}</th><th>${esc(T.c_can)}</th><th></th></tr></thead><tbody>`;
  for (const s of d.shares) {
    const id = esc(s.id);
    out += `<tr><td>${esc(s.label || "–")} <span class="muted mono">${id}</span></td><td>${s.server ? esc(s.server) : `${namesOf(s)}<br><button type="button" class="small" data-names="${id}">${esc(T.change_names)}</button>`}</td><td>${esc(when(s.rotated || s.created))}</td>
      <td>${s.expires ? esc(when(s.expires)) : esc(T.never)}<br>${stateOf(s)}</td>
      <td class="small">${s.seen ? `${esc(when(s.seen.at))}<br><span class="muted">${esc(s.seen.phone ? T.seen_phone : T.seen_computer)}</span>` : `<span class="muted">${esc(T.seen_none)}</span>`}</td>
      <td class="small">${PERMS.map((p) => `<label><input type="checkbox" data-perm="${p}" data-id="${id}"${s.can?.[p] ? " checked" : ""}> ${esc(T["p_" + p])}</label>`).join("<br>")}</td>
      <td class="actions">${s.state === "paused" ? `<button type="button" class="small primary" data-confirm="${id}" data-label="${esc(s.label || s.id)}" data-server="${esc(s.server)}">${esc(T.confirm)}</button> ` : ""}<button type="button" class="small" data-rotate="${id}">${esc(T.rotate)}</button>
      ${s.state === "live" ? `<button type="button" class="small" data-link-agent="${id}">${esc(T.link_agent)}</button>` : ""}
      <button type="button" class="small danger" data-revoke="${id}">${esc(T.revoke)}</button></td></tr>`;
  }
  $("links").innerHTML = out + "</tbody></table></div>";
}

// An action by its name, and on what (0.4.7); the rest as it is written.
function accessWhat(e) {
  const did = T.did?.[String(e.what).replace(/^POST /, "")];
  return `${did ? `<span title="${esc(e.what)}">${esc(did)}</span>` : `<span class="mono">${esc(e.what)}</span>`}${e.target ? `<br><span class="mono small">${esc(e.target)}</span>` : ""}`;
}
const ONLY_ACTIONS = "web.access.actions";
$("access-actions").checked = store.get(ONLY_ACTIONS) === "1";
$("access-actions").addEventListener("change", (e) => { store.set(ONLY_ACTIONS, e.target.checked ? "1" : null); access(); });
async function access() {
  const d = await call("/api/web/access" + ($("access-actions").checked ? "?only=actions" : ""));
  if (!d) return;
  $("access-lead").textContent = fmt(T.access_lead, d.days);
  const wrong = d.wrong || [];
  $("wrong-card").hidden = !wrong.length;
  $("wrong").innerHTML = wrong.length
    ? `<div class="table-wrap"><table><thead><tr><th>${esc(T.a_ip)}</th><th>${esc(T.w_refused)}</th><th>${esc(T.w_blocked)}</th><th>${esc(T.w_last)}</th></tr></thead><tbody>${wrong.map((w) => `<tr><td class="mono">${esc(w.ip)}</td><td>${esc(w.refused)}</td><td>${esc(w.blocked)}</td><td>${esc(when(w.last))}</td></tr>`).join("")}</tbody></table></div>`
    : "";
  if (!d.entries.length) { $("access").innerHTML = `<p class="muted">${esc(T.empty)}</p>`; return; }
  let out = `<div class="table-wrap"><table class="cards"><thead><tr><th>${esc(T.a_at)}</th><th>${esc(T.a_who)}</th><th>${esc(T.a_what)}</th><th>${esc(T.a_ip)}</th><th>${esc(T.a_agent)}</th></tr></thead><tbody>`;
  for (const e of d.entries) out += `<tr><td data-label="${esc(T.a_at)}">${esc(when(e.at))}</td><td class="mono" data-label="${esc(T.a_who)}">${esc(e.who)}</td><td data-label="${esc(T.a_what)}"><div>${accessWhat(e)}</div></td><td class="mono" data-label="${esc(T.a_ip)}">${esc(e.ip)}</td><td class="small muted agent">${esc(e.agent)}</td></tr>`;
  $("access").innerHTML = out + "</tbody></table></div>";
}
// The daily analysis link (0.2.58): on by default, a new one every day.
async function analysis(body, path = "/api/web/analysis") {
  const d = await call(path, body);
  if (!d) return;
  $("analysis-on").hidden = !d.on;
  $("analysis-off-box").hidden = d.on;
  if (d.on) {
    $("analysis-link").value = location.origin + d.path;
    $("analysis-when").textContent = fmt(T.analysis_when, d.date, when(d.rotates_at), Math.round(d.grace_secs / 60), d.ended_default, d.ended_max);
  }
}
$("analysis-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("analysis-link").value); notify(T.copied); } catch { $("analysis-link").select(); }
});
$("analysis-rotate").addEventListener("click", async () => {
  if (!(await ask({ text: T.confirm_analysis_rotate, ok: T.analysis_rotate, danger: true }))) return;
  await analysis({}, "/api/web/analysis/rotate");
  notify(T.analysis_rotated);
});
$("analysis-off").addEventListener("click", async () => {
  if (!(await ask({ text: T.confirm_analysis_off, ok: T.analysis_turn_off, danger: true }))) return;
  await analysis({ on: false });
});
$("analysis-on-btn").addEventListener("click", () => analysis({ on: true }));

// Notices outside the panel (0.4.8): to an address of the owner's, which
// the panel never shows again.
$("alerts-url").setAttribute("aria-label", T.alerts_url);
function paintAlerts(d) {
  if (!d) return;
  $("alerts-off").hidden = $("alerts-test").hidden = !d.on;
  $("alerts-url").value = "";
  $("alerts-url").placeholder = d.on ? `https://${d.host}/…` : "https://n8n.example.com/webhook/…";
  $("alerts-state").className = "small " + (d.on ? d.last_failed > (d.last_ok || 0) ? "bad" : "ok" : "muted");
  $("alerts-state").textContent = !d.on ? T.alerts_is_off
    : d.last_failed > (d.last_ok || 0) ? fmt(T.alerts_failed, d.host, when(d.last_failed))
      : fmt(T.alerts_on, d.host, d.last_ok ? when(d.last_ok) : T.never);
}
// Asked for by the page's own line about it (1.0.0): the card is below.
if (location.hash === "#alerts-card") $("alerts-card").scrollIntoView();
const alerts = async () => paintAlerts(await call("/api/web/alerts"));
$("alerts-save").addEventListener("click", async () => {
  const url = $("alerts-url").value.trim();
  if (!url) { $("alerts-url").focus(); return; }
  const d = await call("/api/web/alerts", { url, pt: LANG === "pt" });
  paintAlerts(d);
  if (d) $("alerts-test").click();
});
$("alerts-test").addEventListener("click", async () => {
  if (await call("/api/web/alerts/test", {})) notify(T.alerts_tested);
  alerts();
});
$("alerts-off").addEventListener("click", async () => {
  if (await ask({ text: T.confirm_alerts_off, ok: T.alerts_turn_off, danger: true })) paintAlerts(await call("/api/web/alerts", { url: "" }));
});

// AI agents (0.3.10): a key each for /mcp, shown once.
let agentKeys = [];
const ACTS = ["print", "screen", "files", "advance", "rerun", "cancel", "pause", "log_link", "sandbox", "hold", "clean", "beats", "apps", "share"];
// An agent for the day's small problems (0.4.11): all but the log's text,
// a whole server's pause, micro apps and links to files, which are work of another kind. Each tick can still be changed before the key.
const OPS = ACTS.filter((p) => !["pause", "apps", "share"].includes(p));
let agentFor = "";
function showKey(d) {
  // A client's: with the words to send them.
  agentFor = d.agent.client || "";
  $("agent-copy-invite").hidden = !d.agent.link;
  $("agent-made").hidden = false;
  $("agent-url").value = location.origin + "/mcp";
  $("agent-key").value = d.key;
  $("agent-key").select();
}
async function agents() {
  const d = await call("/api/web/agents");
  if (!d) return;
  agentKeys = d.agents;
  runKeys(d.agents.filter((a) => a.run));
  const readers = d.agents.filter((a) => !a.run);
  if (!readers.length) { $("agents").innerHTML = `<p class="muted">${esc(T.agents_none)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr><th>${esc(T.c_agent)}</th><th>${esc(T.c_created)}</th><th>${esc(T.c_expires)}</th><th>${esc(T.c_used)}</th><th>${esc(T.c_can)}</th><th></th></tr></thead><tbody>`;
  for (const a of readers) {
    const id = esc(a.id);
    out += `<tr><td>${esc(a.label)} <span class="muted mono">${id}</span>${a.apps?.length ? `<br><span class="small muted">${esc(fmt(T.agent_apps, [...new Set(a.apps.map((x) => `${x.app || "?"} (${x.host})`))].join(", ")))}</span>` : ""}</td><td>${esc(when(a.rotated || a.created))}</td>
      <td>${a.expires ? esc(when(a.expires)) : esc(T.never)}${a.expired ? `<br><span class="small bad">${esc(T.s_expired)}</span>` : ""}</td>
      <td class="small">${a.seen ? esc(when(a.seen)) : `<span class="muted">${esc(T.seen_none)}</span>`}</td>
      <td class="small">${a.link ? esc(fmt(T.agent_of_link, a.client || a.link))
    : [["logs", T.p_logs], ...ACTS.map((p) => [p, T[p === "rerun" ? "ap_rerun" : "p_" + p]])].map(([p, text]) => `<label><input type="checkbox" data-agent-can="${p}" data-id="${id}"${(p === "logs" ? a.logs : a.acts[p]) ? " checked" : ""}> ${esc(text)}</label>`).join("<br>")}</td>
      <td class="actions">${a.expired ? "" : `<button type="button" class="small" data-agent-rotate="${id}">${esc(T.rotate)}</button> `}<button type="button" class="small danger" data-agent-revoke="${id}">${esc(T.revoke)}</button></td></tr>`;
  }
  $("agents").innerHTML = out + "</tbody></table></div>";
}
// Keys for small scripts (0.4.10): each starts scripts, and does nothing else.
function runKeys(keys) {
  if (!keys.length) { $("runs").innerHTML = `<p class="muted">${esc(T.runs_none)}</p>`; return; }
  $("runs").innerHTML = `<div class="table-wrap"><table><thead><tr><th>${esc(T.run_label)}</th><th>${esc(T.c_created)}</th><th>${esc(T.c_used)}</th><th>${esc(T.runs_hour)}</th><th></th></tr></thead><tbody>${keys.map((a) => {
    const id = esc(a.id);
    return `<tr><td>${esc(a.label)} <span class="muted mono">${id}</span></td><td>${esc(when(a.rotated || a.created))}</td>
      <td class="small">${a.seen ? esc(when(a.seen)) : `<span class="muted">${esc(T.seen_none)}</span>`}</td>
      <td><input type="number" min="1" max="10000" value="${esc(a.run.per_hour)}" data-run-hour="${id}" aria-label="${esc(T.runs_hour)}"></td>
      <td class="actions"><button type="button" class="small" data-agent-rotate="${id}">${esc(T.rotate)}</button> <button type="button" class="small danger" data-agent-revoke="${id}">${esc(T.revoke)}</button></td></tr>`;
  }).join("")}</tbody></table></div>`;
}
function showRunKey(d) {
  $("run-made").hidden = false;
  $("run-url").value = location.origin + "/api/run";
  $("run-key").value = d.key;
  $("run-key").select();
}
$("run-create").addEventListener("click", async () => {
  const label = $("run-label").value.trim();
  if (!label) { notify(T.no_agent_label, "warn"); $("run-label").focus(); return; }
  const d = await call("/api/web/agents", { label, run: { per_hour: Number($("run-hour").value) || 1000 } });
  if (!d) return;
  showRunKey(d);
  $("run-label").value = "";
  agents();
});
$("runs").addEventListener("change", async (e) => {
  const id = e.target.dataset.runHour;
  if (!id) return;
  if (await call("/api/web/agents/permissions", { id, logs: false, run: { per_hour: Number(e.target.value) || 0 } })) notify(T.runs_saved);
  agents();
});
const copied = async (text) => { try { await navigator.clipboard.writeText(text); notify(T.copied); } catch { $("run-key").select(); } };
$("run-copy-key").addEventListener("click", () => copied($("run-key").value));
$("run-copy-curl").addEventListener("click", () => copied(`curl -sS ${$("run-url").value} -H "Authorization: Bearer ${$("run-key").value}" -H 'Content-Type: application/json' -d '{"code": "print(1 + 1)"}'`));
$("run-copy-cli").addEventListener("click", () => copied(`claude mcp add --transport http shutup-and-run-scripts ${location.origin}/mcp --header "Authorization: Bearer ${$("run-key").value}"`));
const agentName = (id) => agentKeys.find((a) => a.id === id)?.label || id;
const ticked = (one) => ({ logs: one("logs"), acts: Object.fromEntries(ACTS.map((p) => [p, one(p)])) });
$("agent-ops").addEventListener("click", () => {
  for (const box of document.querySelectorAll("[data-agent-new]")) box.checked = OPS.includes(box.dataset.agentNew);
  if (!$("agent-label").value.trim()) $("agent-label").value = T.agent_ops_name;
  notify(T.agent_ops_ticked);
  $("agent-create").focus();
});
$("agent-create").addEventListener("click", async () => {
  const label = $("agent-label").value.trim();
  if (!label) { notify(T.no_agent_label, "warn"); $("agent-label").focus(); return; }
  const d = await call("/api/web/agents", { label, days: Number($("agent-days").value) || 0, ...ticked((p) => document.querySelector(`[data-agent-new="${p}"]`).checked) });
  if (!d) return;
  showKey(d);
  $("agent-label").value = "";
  for (const box of document.querySelectorAll("[data-agent-new]")) box.checked = box.defaultChecked;
  agents();
});
for (const list of ["agents", "runs"]) $(list).addEventListener("click", async (e) => {
  const rotate = e.target.closest("[data-agent-rotate]")?.dataset.agentRotate;
  const revoke = e.target.closest("[data-agent-revoke]")?.dataset.agentRevoke;
  if (rotate) {
    if (!(await ask({ text: fmt(T.confirm_agent_rotate, agentName(rotate)), ok: T.do_rotate, danger: true }))) return;
    const d = await call("/api/web/agents/rotate", { id: rotate });
    if (d) (d.agent.run ? showRunKey : showKey)(d);
  } else if (revoke) {
    if (!(await ask({ text: fmt(T.confirm_agent_revoke, agentName(revoke)), ok: T.do_revoke, danger: true }))) return;
    if (await call("/api/web/agents/revoke", { id: revoke })) $("agent-made").hidden = $("run-made").hidden = true;
  } else return;
  agents();
});
$("agents").addEventListener("change", async (e) => {
  const { agentCan: what, id } = e.target.dataset;
  if (!what) return;
  // What costs something when it goes wrong asks first.
  const text = T["confirm_agent_" + what];
  if (!e.target.checked || !text || (await ask({ text: fmt(text, agentName(id)), ok: T.do_allow, danger: true }))) {
    await call("/api/web/agents/permissions", { id, ...ticked((p) => document.querySelector(`[data-agent-can="${p}"][data-id="${CSS.escape(id)}"]`).checked) });
  }
  agents();
});
$("agent-copy-key").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("agent-key").value); notify(T.copied); } catch { $("agent-key").select(); }
});
$("agent-copy-invite").addEventListener("click", async () => {
  const text = fmt(T.agent_invite, agentFor, $("agent-url").value, $("agent-key").value).replace(/^, /, "");
  try { await navigator.clipboard.writeText(text); notify(T.copied); } catch { $("agent-key").select(); }
});
$("agent-copy-cli").addEventListener("click", async () => {
  const line = `claude mcp add --transport http shutup-and-run ${$("agent-url").value} --header "Authorization: Bearer ${$("agent-key").value}"`;
  try { await navigator.clipboard.writeText(line); notify(T.copied); } catch { $("agent-key").select(); }
});

// Watch links of one run (0.2.66): made by {watch} in a push, one per job.
async function watches() {
  const d = await call("/api/web/watches");
  if (!d) return;
  $("watches-no-screen").hidden = d.screen;
  if (!d.watches.length) { $("watches").innerHTML = `<p class="muted">${esc(T.watches_none)}</p>`; return; }
  const kind = { waiting: "muted", running: "ok", ended: "muted" };
  let out = `<div class="table-wrap"><table><thead><tr><th>${esc(T.c_server)}</th><th>job_key</th><th>${esc(T.c_created)}</th><th>${esc(T.watch_state)}</th><th>${esc(T.c_seen)}</th><th></th></tr></thead><tbody>`;
  for (const w of d.watches) {
    const at = w.ended || w.seen;
    // Its last screen opened and its screens open now (0.2.67, since the panel started).
    const opened = w.opened ? `${esc(when(w.opened.at))}<br><span class="muted">${esc(w.opened.phone ? T.seen_phone : T.seen_computer)}</span>` : `<span class="muted">${esc(T.seen_none)}</span>`;
    out += `<tr><td>${esc(w.server)}</td><td class="mono">${esc(w.job_key)}</td><td>${esc(when(w.made))}</td>
      <td><span class="small ${kind[w.state] || "muted"}">${esc(T["watch_" + w.state] ?? w.state)}</span>${at ? `<br><span class="small muted">${esc(when(at))}</span>` : ""}</td>
      <td class="small">${opened}${w.watching ? `<br><span class="ok">${esc(fmt(T.watching_now, w.watching))}</span>` : ""}</td>
      <td class="actions">${w.state === "ended" ? "" : `<button type="button" class="small danger" data-end="${esc(w.id)}" data-key="${esc(w.job_key)}">${esc(T.watch_end)}</button>`}</td></tr>`;
  }
  $("watches").innerHTML = out + "</tbody></table></div>";
}
$("watches").addEventListener("click", async (e) => {
  const b = e.target.closest("[data-end]");
  if (!b) return;
  if (!(await ask({ text: fmt(T.confirm_watch_end, b.dataset.key), ok: T.watch_end, danger: true }))) return;
  await call("/api/web/watches/end", { id: b.dataset.end });
  watches();
});

const reload = () => { links(); access(); analysis(); alerts(); agents(); watches(); };
// Who is watching changes by itself: the card is read again while shown.
every(watches, 15);

// Where each link stands (0.2.58): a link whose server's address or token
// changed shows nothing until it is confirmed.
function stateOf(s) {
  const kind = { live: "ok", paused: "warn", removed: "bad", expired: "bad" }[s.state] || "muted";
  return `<span class="small ${kind}">${esc(T["s_" + s.state] ?? s.state)}</span>`;
}
let shares = [];
function paintRevokeServer() {
  const server = $("server").value;
  const n = shares.filter((s) => s.server === server).length;
  $("revoke-server").hidden = !n || $("kind").value !== "server";
  $("revoke-server").textContent = fmt(T.revoke_server, server);
}
$("server").addEventListener("change", paintRevokeServer);
$("revoke-server").addEventListener("click", async () => {
  const server = $("server").value;
  const n = shares.filter((s) => s.server === server).length;
  if (!(await ask({ text: fmt(T.confirm_revoke_server, n, server), ok: T.do_revoke_all, danger: true }))) return;
  const d = await call("/api/web/shares/revoke-server", { server });
  if (d) { notify(fmt(T.revoked_n, d.revoked)); $("made").hidden = true; }
  reload();
});

// A link by name (0.4.3): one client's jobs, on every server.
const namesOf = (s) => [...(s.prefixes || []).map((p) => `<span class="mono">${esc(p)}…</span>`), s.client ? esc(fmt(T.client_is, s.client)) : ""].filter(Boolean).join(", ");
const split = (text) => text.split(/[\s,;]+/).filter(Boolean);
const typedNames = () => ({ prefixes: split($("prefixes").value), client: $("client").value.trim() });
function paintKind() {
  const server = $("kind").value === "server";
  $("server-field").hidden = !server;
  for (const id of ["prefixes-field", "client-field", "preview"]) $(id).hidden = server;
  $("preview-box").hidden = true;
  paintRevokeServer();
}
$("kind").addEventListener("change", paintKind);
for (const id of ["prefixes", "client"]) $(id).addEventListener("input", () => { $("preview-box").hidden = true; });

/** What a preview found, as lines: what the link shows, then what to look at. */
function previewHtml(d) {
  const line = (r) => `<li><span class="mono">${esc(r.job_key || r.label)}</span>${r.job_key && r.label ? ` ${esc(r.label)}` : ""} <span class="muted">${esc(r.server)} · ${esc(T["kind_" + r.kind])}</span></li>`;
  const list = (title, rows, kind = "") => rows.length ? `<details${kind ? " open" : ""}><summary class="${kind}">${esc(fmt(title, rows.length))}</summary><ul class="small">${rows.map(line).join("")}</ul></details>` : "";
  return (d.count ? list(T.pv_shown, d.shown, "ok") : `<p class="warn">${esc(T.pv_empty)}</p>`)
    + d.clashes.map((c) => `<p class="bad">${esc(fmt(T.pv_clash, c.label, [...c.prefixes, c.client].filter(Boolean).join(", ")))}</p>`).join("")
    + d.open.map((p) => `<p class="warn">${esc(fmt(T.pv_open, p, p))}</p>`).join("")
    + (d.silent.length ? `<p class="warn">${esc(fmt(T.pv_silent, d.silent.join(", ")))}</p>` : "")
    + list(T.pv_close, d.close, "warn") + list(T.pv_nobody, d.nobody);
}
$("preview").addEventListener("click", async () => {
  if (!$("prefixes").value.trim() && !$("client").value.trim()) { notify(T.no_prefix, "warn"); $("prefixes").focus(); return; }
  const d = await call("/api/web/shares/preview", typedNames());
  if (!d) return;
  $("preview-box").innerHTML = previewHtml(d);
  $("preview-box").hidden = false;
});

$("create").addEventListener("click", async () => {
  if (!$("label").value.trim()) { notify(T.no_label, "warn"); $("label").focus(); return; }
  const byName = $("kind").value === "names";
  let whose = { server: $("server").value };
  if (byName) {
    whose = typedNames();
    if (!whose.prefixes.length && !whose.client) { notify(T.no_prefix, "warn"); $("prefixes").focus(); return; }
    // Another client's link that would show the same jobs: asked first.
    const seen = await call("/api/web/shares/preview", whose);
    if (!seen) return;
    if (seen.clashes.length && !(await ask({ text: fmt(T.confirm_clash, seen.clashes.map((c) => c.label).join(", ")), ok: T.create, danger: true }))) return;
  }
  const d = await call("/api/web/shares", { ...whose, label: $("label").value, days: Number($("days").value) || 0, can: newCan() });
  if (!d) return;
  showLink(d.path, $("label").value.trim());
  for (const id of ["label", "prefixes", "client"]) $(id).value = "";
  $("preview-box").hidden = true;
  reload();
});
$("copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("made-link").value); notify(T.copied); } catch { $("made-link").select(); }
});
// The link with a few words for the client: open it in the browser itself.
$("copy-invite").addEventListener("click", async () => {
  const text = fmt(T.invite, madeFor, $("made-link").value).replace(/^, /, "");
  try { await navigator.clipboard.writeText(text); notify(T.copied); } catch { $("made-link").select(); }
});
$("links").addEventListener("click", async (e) => {
  const rotate = e.target.closest("[data-rotate]")?.dataset.rotate;
  const revoke = e.target.closest("[data-revoke]")?.dataset.revoke;
  const confirmed = e.target.closest("[data-confirm]");
  const names = e.target.closest("[data-names]")?.dataset.names;
  const forAgent = e.target.closest("[data-link-agent]")?.dataset.linkAgent;
  if (forAgent) {
    const s = shares.find((x) => x.id === forAgent);
    const allows = ["logs", "screen", "cancel", "upcoming", "advance", "rerun"].filter((p) => s.can?.[p]).map((p) => T["p_" + p]).join(", ");
    if (!(await ask({ text: fmt(T.confirm_link_agent, s.label, allows || "–"), ok: T.agent_create }))) return;
    const d = await call("/api/web/agents", { label: fmt(T.link_agent_label, s.label).slice(0, 60), link: forAgent });
    if (!d) return;
    showKey(d);
    $("agent-made").scrollIntoView({ block: "center" });
    agents();
    return;
  }
  if (names) {
    const s = shares.find((x) => x.id === names);
    const text = await ask({ text: fmt(T.ask_names, s.label), ok: T.change_names, input: { label: T.prefixes, value: s.prefixes.join(", ") } });
    if (!text) return;
    const whose = { id: names, prefixes: split(text), client: s.client };
    const seen = await call("/api/web/shares/preview", whose);
    if (!seen) return;
    const clash = seen.clashes.length ? "\n\n" + fmt(T.pv_clash, seen.clashes[0].label, seen.clashes[0].prefixes.join(", ")) : "";
    if (!(await ask({ title: fmt(T.confirm_names, s.label, seen.count), text: clash.trim(), details: seen.shown.map((x) => x.job_key || x.label).join("\n"), ok: T.change_names, danger: Boolean(clash) }))) return;
    if (await call("/api/web/shares/names", whose)) notify(T.names_changed);
  } else if (confirmed) {
    const { confirm: id, label, server } = confirmed.dataset;
    if (!(await ask({ text: fmt(T.confirm_confirm, label, server), ok: T.do_confirm, danger: true }))) return;
    if (await call("/api/web/shares/confirm", { id })) notify(fmt(T.s_live + ": {}", label));
  } else if (rotate) {
    if (!(await ask({ text: fmt(T.confirm_rotate, rotate), ok: T.do_rotate, danger: true }))) return;
    const d = await call("/api/web/shares/rotate", { id: rotate });
    if (d) showLink(d.path, d.share?.label);
  } else if (revoke) {
    if (!(await ask({ text: fmt(T.confirm_revoke, revoke), ok: T.do_revoke, danger: true }))) return;
    if (await call("/api/web/shares/revoke", { id: revoke })) $("made").hidden = true;
  } else return;
  reload();
});
// Control implies watching; watching unticked takes control with it.
$("new-can").addEventListener("change", (e) => {
  const p = e.target.dataset.new;
  if (p === "control" && e.target.checked) document.querySelector('[data-new="screen"]').checked = true;
  if (p === "screen" && !e.target.checked) document.querySelector('[data-new="control"]').checked = false;
});
$("links").addEventListener("change", async (e) => {
  const id = e.target.dataset.id;
  if (!id || !e.target.dataset.perm) return;
  const can = Object.fromEntries(PERMS.map((p) => [p, document.querySelector(`[data-perm="${p}"][data-id="${CSS.escape(id)}"]`).checked]));
  if (e.target.dataset.perm === "screen" && !can.screen) can.control = false;
  if (e.target.dataset.perm === "control" && can.control) can.screen = true;
  await call("/api/web/shares/permissions", { id, can });
  reload();
});
$("logout").addEventListener("click", async () => { await request("/api/web/logout", { body: {} }); location.assign("/login"); });
paintKind();
reload();
