"use strict";
// The administrator's page of client links and of the access log.
const PT = document.documentElement.dataset.lang === "pt";
const T = PT
  ? { back: "← Monitor", logout: "Sair", links: "Links de clientes", links_lead: "Cada link mostra a um cliente as tarefas em execução de um servidor, mais o que você marcar: o log, ver a tela, controlar a tela, cancelar. As permissões ficam aqui no painel: mudá-las vale no próximo pedido do cliente, e uma tela aberta que perdeu a permissão fecha. Girar faz um link novo e o antigo para na hora.", can: "O link permite:", p_logs: "ver o log", p_screen: "ver a tela", p_control: "controlar a tela", p_cancel: "cancelar", c_can: "Permite", no_screen: "Este painel não tem nome para telas (MONITOR_SCREEN_URL): ver e controlar a tela ficam marcados, mas não abrem até ele ter.", server: "Servidor", label: "Nome do cliente", days: "Dias (0 = até girar)", create: "Criar link", made: "Copie agora: este link não aparece de novo.", copy: "Copiar", copied: "Copiado.", rotate: "Girar", revoke: "Revogar", confirm_rotate: "Girar o link {}? O link atual para na hora.", confirm_revoke: "Revogar o link {}? O cliente perde o acesso na hora.", none: "Nenhum link ainda.", c_label: "Cliente", c_server: "Servidor", c_created: "Criado", c_expires: "Vale até", c_state: "", never: "até girar", expired: "vencido", access: "Acessos", access_lead: "Cada acesso fica {} dias: entradas, links abertos, visitas e ações.", a_at: "Quando", a_ip: "Endereço", a_who: "Quem", a_what: "O quê", a_agent: "Navegador", empty: "Nada ainda." }
  : { back: "← Monitor", logout: "Sign out", links: "Client links", links_lead: "Each link shows a client the running jobs of one server, plus what you tick: the log, watching the screen, controlling it, cancelling. The permissions stay here on the panel: a change holds from the client's next request, and an open screen that lost its permission closes. Rotating makes a new link and the old one stops at once.", can: "The link allows:", p_logs: "see the log", p_screen: "watch the screen", p_control: "control the screen", p_cancel: "cancel", c_can: "Allows", no_screen: "This panel has no name for screens (MONITOR_SCREEN_URL): watching and controlling stay ticked, but do not open until it has one.", server: "Server", label: "Client's name", days: "Days (0 = until rotated)", create: "Make link", made: "Copy it now: this link is not shown again.", copy: "Copy", copied: "Copied.", rotate: "Rotate", revoke: "Revoke", confirm_rotate: "Rotate link {}? The current link stops at once.", confirm_revoke: "Revoke link {}? The client loses access at once.", none: "No link yet.", c_label: "Client", c_server: "Server", c_created: "Made", c_expires: "Valid until", c_state: "", never: "until rotated", expired: "expired", access: "Access", access_lead: "Every visit is kept {} days: sign-ins, links opened, views and actions.", a_at: "When", a_ip: "Address", a_who: "Who", a_what: "What", a_agent: "Browser", empty: "Nothing yet." };
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const when = (unix) => (unix ? new Date(unix * 1000).toLocaleString(PT ? "pt-BR" : "en") : "–");
for (const [id, key] of [["back", "back"], ["logout", "logout"], ["links-title", "links"], ["links-lead", "links_lead"], ["l-server", "server"], ["l-label", "label"], ["l-days", "days"], ["create", "create"], ["made-lead", "made"], ["copy", "copy"], ["access-title", "access"], ["l-can", "can"], ["no-screen", "no_screen"]]) $(id).textContent = T[key];
for (const el of document.querySelectorAll("[data-t]")) el.textContent = T[el.dataset.t];
const PERMS = ["logs", "screen", "control", "cancel"];
const newCan = () => Object.fromEntries(PERMS.map((p) => [p, document.querySelector(`[data-new="${p}"]`).checked]));

async function call(path, body) {
  const r = await fetch(path, body === undefined ? { cache: "no-store" } : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  if (r.status === 401) { location.href = "/login"; throw new Error("signed out"); }
  const data = await r.json().catch(() => ({}));
  if (!r.ok || data.ok === false) { flash(data.error || r.statusText, "bad"); throw new Error(data.error || r.statusText); }
  return data;
}
function flash(text, kind) { $("flash").hidden = false; $("flash").className = "flash " + (kind || "ok"); $("flash").textContent = text; }

function showLink(path) {
  $("made").hidden = false;
  $("made-link").value = location.origin + path;
  $("made-link").select();
}

async function links() {
  const d = await call("/api/web/shares");
  const sel = $("server");
  const chosen = sel.value;
  sel.innerHTML = d.servers.map((s) => `<option>${esc(s)}</option>`).join("");
  if (chosen) sel.value = chosen;
  $("no-screen").hidden = d.screen !== false;
  if (!d.shares.length) { $("links").innerHTML = `<p class="muted">${esc(T.none)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr><th>${T.c_label}</th><th>${T.c_server}</th><th>${T.c_created}</th><th>${T.c_expires}</th><th>${T.c_can}</th><th></th></tr></thead><tbody>`;
  for (const s of d.shares) {
    out += `<tr><td>${esc(s.label || "–")} <span class="muted mono">${esc(s.id)}</span></td><td>${esc(s.server)}</td><td>${esc(when(s.rotated || s.created))}</td>
      <td>${s.expires ? esc(when(s.expires)) : esc(T.never)}${s.valid ? "" : ` <span class="bad">${esc(T.expired)}</span>`}</td>
      <td class="small">${PERMS.map((p) => `<label><input type="checkbox" data-perm="${p}" data-id="${esc(s.id)}"${s.can && s.can[p] ? " checked" : ""}> ${esc(T["p_" + p])}</label>`).join("<br>")}</td>
      <td class="actions"><button type="button" class="small" data-rotate="${esc(s.id)}">${esc(T.rotate)}</button>
      <button type="button" class="small danger" data-revoke="${esc(s.id)}">${esc(T.revoke)}</button></td></tr>`;
  }
  $("links").innerHTML = out + "</tbody></table></div>";
}

async function access() {
  const d = await call("/api/web/access");
  $("access-lead").textContent = T.access_lead.replace("{}", d.days);
  if (!d.entries.length) { $("access").innerHTML = `<p class="muted">${esc(T.empty)}</p>`; return; }
  let out = `<div class="table-wrap"><table><thead><tr><th>${T.a_at}</th><th>${T.a_ip}</th><th>${T.a_who}</th><th>${T.a_what}</th><th>${T.a_agent}</th></tr></thead><tbody>`;
  for (const e of d.entries) out += `<tr><td>${esc(when(e.at))}</td><td class="mono">${esc(e.ip)}</td><td class="mono">${esc(e.who)}</td><td class="mono">${esc(e.what)}</td><td class="small muted">${esc(e.agent)}</td></tr>`;
  $("access").innerHTML = out + "</tbody></table></div>";
}

$("create").addEventListener("click", async () => {
  const d = await call("/api/web/shares", { server: $("server").value, label: $("label").value, days: Number($("days").value) || 0, can: newCan() });
  showLink(d.path);
  $("label").value = "";
  links(); access();
});
$("copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText($("made-link").value); flash(T.copied); } catch { $("made-link").select(); }
});
$("links").addEventListener("click", async (e) => {
  const rotate = e.target.closest("[data-rotate]")?.dataset.rotate;
  const revoke = e.target.closest("[data-revoke]")?.dataset.revoke;
  if (rotate && confirm(T.confirm_rotate.replace("{}", rotate))) { const d = await call("/api/web/shares/rotate", { id: rotate }); showLink(d.path); }
  else if (revoke && confirm(T.confirm_revoke.replace("{}", revoke))) { await call("/api/web/shares/revoke", { id: revoke }); $("made").hidden = true; }
  else return;
  links(); access();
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
  const can = Object.fromEntries(PERMS.map((p) => [p, document.querySelector(`[data-perm="${p}"][data-id="${id}"]`).checked]));
  if (e.target.dataset.perm === "screen" && !can.screen) can.control = false;
  await call("/api/web/shares/permissions", { id, can }).catch(() => {});
  links(); access();
});
$("logout").addEventListener("click", async () => { await call("/api/web/logout", {}).catch(() => {}); location.href = "/login"; });
links(); access();
