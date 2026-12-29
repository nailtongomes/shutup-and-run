// How to (0.4.10): the guides of guides.json, the same the agents' tool
// find_docs reads. A snippet names this panel by its address; the monitor of
// a PC is no such panel, and shows an example's.
import { $, LANG, esc, fill, fmt, notify, onUnauthorized, request, texts } from "/ui/core.js";

const T = texts("guides");
fill(T);
onUnauthorized(() => location.assign("/login?to=/guides"));
$("docs").href = "/docs?lang=" + LANG;

const plain = (text) => text.toLowerCase().normalize("NFD").replace(/\p{M}/gu, "");
// `code` in the words of a guide; all else is text.
const words = (text) => esc(text).replace(/`([^`]+)`/g, "<code>$1</code>").replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>");

const r = await request("/api/guides");
if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); }
const guides = r.ok ? r.data.guides : [];
const panel = r.data?.web ? location.origin : "https://monitor.example.com";
$("guides").innerHTML = guides.map((g, i) => `<section class="card" id="${esc(g.id)}">
  <h2>${esc(g.title[LANG])}</h2>
  <p class="small">${words(g.what[LANG])}</p>
  ${g.snippet ? `<div class="table-wrap"><pre><code>${esc(g.snippet.replaceAll("PANEL", panel))}</code></pre></div>` : ""}
  <div class="row">
    ${g.snippet ? `<button type="button" class="small" data-copy="${i}">${esc(T.copy)}</button>` : ""}
    <a href="${esc(g.page[LANG])}" target="_blank" rel="noreferrer">${esc(T.page)}</a>
  </div>
</section>`).join("");
$("guides").addEventListener("click", async (e) => {
  if (!e.target.closest("[data-copy]")) return;
  const code = e.target.closest("section").querySelector("code:is(pre code)");
  try { await navigator.clipboard.writeText(code.textContent); notify(T.copied); } catch { getSelection().selectAllChildren(code); }
});

$("find").addEventListener("input", () => {
  const asked = plain($("find").value).split(/\s+/).filter(Boolean);
  let shown = 0;
  for (const g of guides) {
    const text = plain([g.title.en, g.title.pt, g.what[LANG], g.words].join(" "));
    const has = asked.every((w) => text.includes(w));
    $(g.id).hidden = !has;
    shown += has;
  }
  $("none").hidden = !!shown;
});
if (location.hash) $(location.hash.slice(1))?.scrollIntoView();
