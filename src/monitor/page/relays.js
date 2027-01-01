// The relays of internet sharing: their PCs, servers and invites.
import { $, ask, bytes, esc, fmt, openDialog, span, store } from "/ui/core.js";
import { call, flash, selected, state, T } from "/page/state.js";
import { OWN_FOLDER, ownFolder } from "/page/scripts.js";
import { openPush } from "/page/push.js";
import { refresh } from "/page/fleet.js";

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
export function renderRelays() {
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
