// An app asks to connect to /mcp (0.4.3): who it is, where it goes back to,
// and the agent's key that says what it may do. The key goes to this panel
// only; the app gets tokens that stand for it.
import { $, fill, fmt, request, texts } from "/ui/core.js";

const T = texts("oauth");
fill(T);
const query = location.search;
const say = (text) => { const f = $("flash"); f.hidden = !text; f.className = "flash bad"; f.textContent = text; };

async function ask(more) {
  const r = await request("/api/oauth/ask", { body: { query, ...more } });
  if (r.ok && r.data.go) { location.replace(r.data.go); return null; }
  if (r.ok) return r.data;
  if (r.status === 429) say(fmt(T.wait, Math.ceil((Number(r.response.headers.get("retry-after")) || 900) / 60)));
  else say(r.status === 403 ? T.wrong : fmt(T.cannot, r.data.error));
  return null;
}

$("allow").addEventListener("submit", async (e) => {
  e.preventDefault();
  say("");
  $("yes").disabled = true;
  await ask({ key: $("key").value.trim() });
  $("yes").disabled = false;
  $("key").select();
});
$("no").addEventListener("click", () => ask({ deny: true }));

const d = await ask({});
if (d) {
  $("who").textContent = fmt(T.who, d.app || T.unnamed);
  $("said").textContent = d.document ? fmt(T.said_by, d.document) : T.said_itself;
  $("host").textContent = d.host;
  $("here").hidden = !d.here;
  $("allow").hidden = false;
  $("key").focus();
}
