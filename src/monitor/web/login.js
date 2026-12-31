// The administrator's sign-in of the web panel: one credential, a session cookie.
import { $, fill, fmt, request, texts } from "/ui/core.js";

const T = texts("login");
fill(T);
const say = (text, kind) => { const f = $("flash"); f.hidden = !text; f.className = "flash " + kind; f.textContent = text; };
// The cookies are `Secure` and `__Host-`: on plain HTTP (other than this
// machine's own name) a sign-in seems to work and then answers 401.
const plain = location.protocol !== "https:" && !["localhost", "127.0.0.1", "[::1]"].includes(location.hostname);
if (plain) say(T.plain, "warn");

/** The page that sent here, when it is one of the panel's own. */
function back() {
  const to = new URLSearchParams(location.search).get("to") || "/";
  return /^\/(web|beats|secrets|guides|apps|share)?(#.*)?$/.test(to) ? to : "/";
}

$("login").addEventListener("submit", async (e) => {
  e.preventDefault();
  const credential = $("credential").value.trim();
  if (!credential) return;
  $("enter").disabled = true;
  const r = await request("/api/web/login", { body: { credential } });
  $("enter").disabled = false;
  if (r.ok) { location.href = back(); return; }
  if (r.status === 429) say(fmt(T.wait, Math.ceil((Number(r.response.headers.get("retry-after")) || 900) / 60)), "bad");
  else if (r.status === 401) say(T.wrong, "bad");
  else say(r.data.error, "bad");
  $("credential").select();
});
$("credential").focus();
