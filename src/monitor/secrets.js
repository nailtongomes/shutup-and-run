// The monitor's secrets, for the person who saved them (0.2.61): each
// Value of `{{kv.NAME}}` and each server's token, hidden until Show, which
// asks once per visit. Nothing is kept on the page: a value shown hides
// again after a minute, and leaving the page forgets it.
import { $, ask, esc, fill, fmt, notify, onUnauthorized, request, texts } from "/ui/core.js";

const T = texts("secrets");
fill(T);
onUnauthorized(() => location.assign("/login?to=/secrets"));
const SHOWN_MS = 60_000;
let agreed = false;
const timers = new Map();

async function agree() {
  if (agreed) return true;
  agreed = await ask({ text: T.confirm, ok: T.show, danger: true });
  return agreed;
}

async function reveal(kind, name) {
  if (!(await agree())) return null;
  const r = await request("/api/secrets/reveal", { body: { kind, name } });
  if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); return null; }
  return r.data.value;
}

function note(item) {
  const parts = [fmt(T.length, item.length)];
  if (item.edges) parts.push(`<span class="warn">${esc(T.edges)}</span>`);
  if (item.lines) parts.push(`<span class="warn">${esc(T.lines)}</span>`);
  return parts.map((p) => (p.startsWith("<") ? p : esc(p))).join(" · ");
}

function rows(kind, list) {
  if (!list.length) return `<p class="muted">${esc(T.none)}</p>`;
  return `<div class="table-wrap"><table><thead><tr><th>${esc(T.name)}</th>${kind === "server" ? `<th>${esc(T.url)}</th>` : ""}<th>${esc(T.value)}</th><th></th></tr></thead><tbody>${list.map((item) => {
    const id = `${kind}:${item.name}`;
    return `<tr><td class="mono">${kind === "kv" ? esc(`{{kv.${item.name}}}`) : esc(item.name)}</td>
      ${kind === "server" ? `<td class="mono small wrap">${esc(item.url)}</td>` : ""}
      <td class="wrap"><code class="secret" data-for="${esc(id)}">••••••••</code><div class="small muted">${note(item)}</div></td>
      <td class="actions"><button type="button" class="small" data-show="${esc(id)}">${esc(T.show)}</button>
      <button type="button" class="small" data-copy="${esc(id)}">${esc(T.copy)}</button></td></tr>`;
  }).join("")}</tbody></table></div>`;
}

const cell = (id) => [...document.querySelectorAll("code.secret")].find((c) => c.dataset.for === id);
const split = (id) => { const i = id.indexOf(":"); return [id.slice(0, i), id.slice(i + 1)]; };

function hide(id) {
  const c = cell(id);
  if (c) { c.textContent = "••••••••"; c.classList.remove("shown"); }
  const b = [...document.querySelectorAll("button[data-show]")].find((x) => x.dataset.show === id);
  if (b) b.textContent = T.show;
  clearTimeout(timers.get(id));
  timers.delete(id);
}

async function load() {
  const r = await request("/api/secrets");
  if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); return; }
  $("servers").innerHTML = rows("server", r.data.servers);
  $("values").innerHTML = rows("kv", r.data.values);
}

document.addEventListener("click", async (event) => {
  const el = event.target.closest("button");
  if (!el) return;
  if (el.dataset.show) {
    const id = el.dataset.show;
    if (timers.has(id)) { hide(id); return; }
    const value = await reveal(...split(id));
    if (value == null) return;
    // Spaces at the ends and line breaks are drawn, so a bad paste shows.
    cell(id).textContent = value.replace(/^\s+|\s+$/g, (m) => m.replace(/ /g, "␠").replace(/\t/g, "⇥").replace(/\r?\n/g, "↵"));
    cell(id).classList.add("shown");
    el.textContent = T.hide;
    timers.set(id, setTimeout(() => hide(id), SHOWN_MS));
  } else if (el.dataset.copy) {
    const value = await reveal(...split(el.dataset.copy));
    if (value == null) return;
    try { await navigator.clipboard.writeText(value); notify(T.copied, "ok"); } catch (_) { notify(T.copy_failed, "bad"); }
  } else if (el.id === "hide-all") {
    for (const id of [...timers.keys()]) hide(id);
  } else if (el.id === "copy-all") {
    if (!(await agree())) return;
    const r = await request("/api/secrets/reveal", { body: { kind: "all", name: "" } });
    if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); return; }
    try { await navigator.clipboard.writeText(JSON.stringify(r.data.value, null, 2)); notify(T.copied_all, "ok"); } catch (_) { notify(T.copy_failed, "bad"); }
  }
});

load();
