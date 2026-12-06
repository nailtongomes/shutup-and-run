"use strict";
// The administrator's sign-in of the web panel: one credential, a session cookie.
const PT = document.documentElement.dataset.lang === "pt";
const T = PT
  ? { title: "Entrar", lead: "A credencial de administrador, feita por `monitor web-credential` onde o painel roda.", enter: "Entrar", wrong: "Credencial errada.", wait: "Muitas tentativas erradas deste endereço: espere {} min.", plain: "Esta página não está em HTTPS: o navegador não guarda o cookie da sessão e a entrada não fica. Abra pelo nome do seu proxy (https://...)." }
  : { title: "Sign in", lead: "The administrator's credential, made by `monitor web-credential` where the panel runs.", enter: "Sign in", wrong: "Wrong credential.", wait: "Too many wrong attempts from this address: wait {} min.", plain: "This page is not on HTTPS: the browser does not keep the session's cookie and the sign-in will not hold. Open it by your proxy's name (https://...)." };
const $ = (id) => document.getElementById(id);
$("title").textContent = T.title;
$("lead").textContent = T.lead;
$("enter").textContent = T.enter;
// The cookies are `Secure` and `__Host-`: on plain HTTP (other than this
// machine's own name) a sign-in seems to work and then answers 401.
if (location.protocol !== "https:" && !["localhost", "127.0.0.1", "[::1]"].includes(location.hostname)) {
  $("flash").hidden = false;
  $("flash").className = "flash warn";
  $("flash").textContent = T.plain;
}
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
