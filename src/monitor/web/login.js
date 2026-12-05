"use strict";
// The administrator's sign-in of the web panel: one credential, a session cookie.
const PT = document.documentElement.dataset.lang === "pt";
const T = PT
  ? { title: "Entrar", lead: "A credencial de administrador, feita por `monitor web-credential` onde o painel roda.", enter: "Entrar", wrong: "Credencial errada.", wait: "Muitas tentativas erradas deste endereço: espere {} min." }
  : { title: "Sign in", lead: "The administrator's credential, made by `monitor web-credential` where the panel runs.", enter: "Sign in", wrong: "Wrong credential.", wait: "Too many wrong attempts from this address: wait {} min." };
const $ = (id) => document.getElementById(id);
$("title").textContent = T.title;
$("lead").textContent = T.lead;
$("enter").textContent = T.enter;
async function enter() {
  const credential = $("credential").value.trim();
  if (!credential) return;
  const r = await fetch("/api/web/login", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ credential }) });
  if (r.ok) { location.href = "/"; return; }
  const data = await r.json().catch(() => ({}));
  $("flash").hidden = false;
  $("flash").className = "flash bad";
  if (r.status === 429) $("flash").textContent = T.wait.replace("{}", Math.ceil((Number(r.headers.get("retry-after")) || 900) / 60));
  else if (r.status === 401) $("flash").textContent = T.wrong;
  else $("flash").textContent = data.error || r.statusText;
}
$("enter").addEventListener("click", enter);
$("credential").addEventListener("keydown", (e) => { if (e.key === "Enter") enter(); });
$("credential").focus();
