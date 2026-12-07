// The administrator's page of client links and of the access log.
import { $, ask, esc, fill, fmt, notify, onUnauthorized, request, texts, when } from "/ui/core.js";

const T = texts("web");
fill(T);
onUnauthorized(() => location.assign("/login"));
const PERMS = ["logs", "screen", "control", "cancel"];
const newCan = () => Object.fromEntries(PERMS.map((p) => [p, document.querySelector(`[data-new="${p}"]`).checked]));

/** The answer's body, or null after saying what went wrong. */
async function call(path, body) {
  const r = await request(path, { body });
  if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); return null; }
  return r.data;
}

function showLink(path) {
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
  if (!d.shares.length) { $("links").innerHTML = `<p class="muted">${esc(T.none)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr><th>${esc(T.c_label)}</th><th>${esc(T.c_server)}</th><th>${esc(T.c_created)}</th><th>${esc(T.c_expires)}</th><th>${esc(T.c_can)}</th><th></th></tr></thead><tbody>`;
  for (const s of d.shares) {
    const id = esc(s.id);
    out += `<tr><td>${esc(s.label || "–")} <span class="muted mono">${id}</span></td><td>${esc(s.server)}</td><td>${esc(when(s.rotated || s.created))}</td>
      <td>${s.expires ? esc(when(s.expires)) : esc(T.never)}${s.valid ? "" : ` <span class="bad">${esc(T.expired)}</span>`}</td>
      <td class="small">${PERMS.map((p) => `<label><input type="checkbox" data-perm="${p}" data-id="${id}"${s.can?.[p] ? " checked" : ""}> ${esc(T["p_" + p])}</label>`).join("<br>")}</td>
      <td class="actions"><button type="button" class="small" data-rotate="${id}">${esc(T.rotate)}</button>
      <button type="button" class="small danger" data-revoke="${id}">${esc(T.revoke)}</button></td></tr>`;
  }
  $("links").innerHTML = out + "</tbody></table></div>";
}

async function access() {
  const d = await call("/api/web/access");
  if (!d) return;
  $("access-lead").textContent = fmt(T.access_lead, d.days);
  if (!d.entries.length) { $("access").innerHTML = `<p class="muted">${esc(T.empty)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr><th>${esc(T.a_at)}</th><th>${esc(T.a_ip)}</th><th>${esc(T.a_who)}</th><th>${esc(T.a_what)}</th><th>${esc(T.a_agent)}</th></tr></thead><tbody>`;
  for (const e of d.entries) out += `<tr><td>${esc(when(e.at))}</td><td class="mono">${esc(e.ip)}</td><td class="mono">${esc(e.who)}</td><td class="mono">${esc(e.what)}</td><td class="small muted">${esc(e.agent)}</td></tr>`;
  $("access").innerHTML = out + "</tbody></table></div>";
}
const reload = () => { links(); access(); };

$("create").addEventListener("click", async () => {
  const d = await call("/api/web/shares", { server: $("server").value, label: $("label").value, days: Number($("days").value) || 0, can: newCan() });
  if (!d) return;
  showLink(d.path);
  $("label").value = "";
  reload();
});
$("copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("made-link").value); notify(T.copied); } catch { $("made-link").select(); }
});
$("links").addEventListener("click", async (e) => {
  const rotate = e.target.closest("[data-rotate]")?.dataset.rotate;
  const revoke = e.target.closest("[data-revoke]")?.dataset.revoke;
  if (rotate) {
    if (!(await ask({ text: fmt(T.confirm_rotate, rotate), ok: T.do_rotate, danger: true }))) return;
    const d = await call("/api/web/shares/rotate", { id: rotate });
    if (d) showLink(d.path);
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
reload();
