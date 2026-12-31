// Files shared by a link, and those someone sends by one (1.9.0): they wait
// on a server of the owner's, out of the robots' reach
// (`src/webpanel/shared.rs`). A link's address is said once, when it is made.
import { $, ask, bytes, esc, every, fill, fmt, notify, onUnauthorized, openDialog, putFile, request, texts, when } from "/ui/core.js";

const T = texts("share");
fill(T);
onUnauthorized(() => location.assign("/login?to=/share"));

let data = null;

const OWN = { AGENT_NOT_NOW: "e_not_now", AGENT_NOT_FOUND: "e_gone", AGENT_SERVER_AWAY: "e_away", AGENT_NEEDS_PERSON: "e_no_server" };
function said(r) {
  const a = r.data || {};
  if (T[OWN[a.code]]) return T[OWN[a.code]];
  return a.hint || a.error || fmt(T.refused, r.status);
}

const row = (name, state, tone, line, buttons) => `<tr><td><span class="mono">${esc(name)}</span><br><span class="small muted">${state ? `<span class="${tone}">${esc(state)}</span> · ` : ""}${esc(line)}</span></td><td>${buttons}</td></tr>`;
const table = (rows) => rows.length ? `<table class="scripts"><tbody>${rows.join("")}</tbody></table>` : "";
const button = (act, id, text, tone = "") => `<button type="button" class="small ${tone}" data-act="${act}" data-id="${esc(id)}">${esc(text)}</button>`;

const nameOf = (l) => l.sent ? l.path : [l.robot, l.path].filter(Boolean).join(" / ") + (l.zip ? ".zip" : "");
function linkRow(l) {
  const live = l.state === "live";
  const line = [fmt(T.taken, l.taken, l.downloads), fmt(T.until, when(l.until)), l.last ? fmt(T.last, when(l.last)) : "", l.password ? T.locked : "", l.by ? fmt(T.by, l.by) : "", l.server].filter(Boolean).join(" · ");
  const more = ["live", "used", "expired"].includes(l.state) ? button("extend", l.id, T.extend) : "";
  return row(nameOf(l), T["s_" + l.state] || l.state, live ? "ok" : "warn", line, `${more} ${button("end", l.id, live ? T.end : T.remove, live ? "danger" : "")}`);
}

let painted = "";
function paint() {
  const d = data;
  const none = !d.servers.length;
  $("none").hidden = !none;
  $("none").textContent = T.no_server;
  for (const id of ["send-form", "place-form"]) {
    const select = $(id).elements.server, was = select.value;
    const options = `<option value="">${esc(T.any_server)}</option>` + d.servers.map((s) => `<option value="${esc(s.name)}">${esc(fmt(T.server_room, s.name, bytes(s.room)))}</option>`).join("");
    if (select.dataset.shown !== options && document.activeElement !== select) { select.innerHTML = options; select.dataset.shown = options; select.value = was; }
    $(id).querySelector("button[type=submit]").disabled = none;
  }
  const html = JSON.stringify([d.links, d.places, d.got]);
  if (html === painted) return;
  painted = html;
  $("links").innerHTML = table(d.links.map(linkRow)) || `<p class="small muted">${esc(T.no_links)}</p>`;
  $("got").innerHTML = d.got.length ? `<h3>${esc(T.got)}</h3>${table(d.got.map((g) => row(g.name, "", "", [bytes(g.bytes), when(g.at), g.label, fmt(T.kept_until, when(g.until)), g.server].filter(Boolean).join(" · "),
    `${button("take", g.id, T.download)} ${button("got-end", g.id, T.delete, "danger")}`)))}` : "";
  $("places").innerHTML = d.places.length ? `<h3>${esc(T.places)}</h3>${table(d.places.map((p) => row(p.label || T.no_label, T["p_" + p.state] || p.state, p.state === "live" ? "ok" : "warn",
    [fmt(T.got_of, p.got, p.files), fmt(T.until, when(p.until)), p.password ? T.locked : "", p.server].filter(Boolean).join(" · "), button("place-end", p.id, p.state === "live" ? T.end : T.remove, p.state === "live" ? "danger" : ""))))}` : "";
}

async function load() {
  const r = await request("/api/web/share");
  if (!r.ok) { if (r.status !== 401) notify(said(r), "bad", { key: "share" }); return; }
  data = r.data;
  paint();
}
const again = (r) => { if (r.ok) load(); else notify(said(r), "bad"); return r.ok; };

for (const el of document.querySelectorAll("[data-copy]")) {
  el.addEventListener("click", async () => {
    const box = $(el.dataset.copy);
    box.select();
    try { await navigator.clipboard.writeText(box.value); notify(T.copied); } catch { /* not allowed: it is selected */ }
  });
}

let leaving = false;
addEventListener("beforeunload", (event) => { if (leaving) event.preventDefault(); });
$("send-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = $("send-form"), f = form.elements, file = f.file.files[0];
  if (!file) return;
  if (file.size > data.most.bytes) return notify(fmt(T.too_large, bytes(data.most.bytes)), "bad");
  const asked = new URLSearchParams({ file: file.name, days: f.days.value, downloads: f.downloads.value });
  if (f.server.value) asked.set("server", f.server.value);
  const go = form.querySelector("button[type=submit]");
  go.disabled = leaving = true;
  $("send-out").hidden = true;
  const headers = f.password.value ? { "x-password": encodeURIComponent(f.password.value) } : {};
  const r = await putFile("POST", `/api/web/share/put?${asked}`, file, headers, (part) => { $("send-now").textContent = fmt(T.sending, part); });
  go.disabled = leaving = false;
  $("send-now").textContent = "";
  if (!r.ok) { notify(said(r), "bad"); return; }
  form.reset();
  $("send-out").hidden = false;
  $("send-url").value = r.data.link;
  $("send-url").select();
  load();
});

$("place-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const f = $("place-form").elements;
  const r = await request("/api/web/share/place", { body: { server: f.server.value || null, label: f.label.value.trim(), days: Number(f.days.value), files: Number(f.files.value), password: f.password.value || null } });
  if (!again(r)) return;
  $("place-form").reset();
  $("place-out").hidden = false;
  $("place-url").value = r.data.link;
  $("place-url").select();
});

let extending = null;
$("links").addEventListener("click", async (event) => {
  const d = event.target.closest("[data-act]")?.dataset, link = data.links.find((l) => l.id === d?.id);
  if (!link) return;
  if (d.act === "extend") {
    extending = link;
    $("extend-form").reset();
    $("extend-flash").hidden = true;
    $("extend-what").textContent = nameOf(link);
    if (link.taken >= link.downloads) $("extend-form").elements.downloads.value = data.defaults.downloads;
    return openDialog($("extend-dialog"));
  }
  if (link.state === "live" && !(await ask({ text: fmt(link.sent ? T.confirm_end_sent : T.confirm_end, nameOf(link)), ok: T.end, danger: true }))) return;
  again(await request("/api/web/downloads/end", { body: { id: link.id } }));
});
$("extend-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const f = $("extend-form").elements;
  const r = await request("/api/web/downloads/extend", { body: { id: extending.id, days: Number(f.days.value), downloads: Number(f.downloads.value) } });
  if (!r.ok) { $("extend-flash").hidden = false; $("extend-flash").textContent = said(r); return; }
  $("extend-dialog").close();
  notify(T.extended);
  load();
});

$("places").addEventListener("click", async (event) => {
  const d = event.target.closest("[data-act]")?.dataset, place = data.places.find((p) => p.id === d?.id);
  if (!place || (place.state === "live" && !(await ask({ text: fmt(T.confirm_end, place.label || T.no_label), ok: T.end, danger: true })))) return;
  again(await request("/api/web/share/place/end", { body: { id: place.id } }));
});
$("got").addEventListener("click", async (event) => {
  const el = event.target.closest("[data-act]"), got = data.got.find((g) => g.id === el?.dataset.id);
  if (!got) return;
  if (el.dataset.act === "got-end") {
    if (await ask({ text: fmt(T.confirm_delete, got.name), ok: T.delete, danger: true })) again(await request("/api/web/share/got/end", { body: { id: got.id } }));
    return;
  }
  el.disabled = true;
  const r = await fetch("/api/web/share/got", { method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: JSON.stringify({ id: got.id }) }).catch(() => null);
  if (r?.ok && r.headers.has("content-disposition")) {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(await r.blob());
    link.download = got.name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
  } else notify(T.not_downloaded, "bad");
  el.disabled = false;
});
for (const el of document.querySelectorAll("[data-close]")) el.addEventListener("click", () => el.closest("dialog").close());
every(load, 15);
