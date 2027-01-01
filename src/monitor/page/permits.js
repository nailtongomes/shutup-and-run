// What a server lets the holder of its token do.
import { $, ask, esc, fmt, openDialog } from "/ui/core.js";
import { atLeast, call, DESKTOP_LINE, inOrder, note, onWindows, serverName, shownName, state, systemMark, T } from "/page/state.js";
import { PERMITS_SINCE } from "/page/server.js";
import { refusal } from "/page/scripts.js";
import { refresh } from "/page/fleet.js";

let permits = null;
export async function openPermits(server) {
  const s = state.servers.find((x) => x.name === server);
  if (!s) return;
  const at = permits = { server, windows: onWindows(s), now: null };
  $("permits-title").textContent = fmt(T.permits_title, serverName(s));
  $("permits-now").hidden = $("permits-old").hidden = true;
  $("permits-add").reset();
  $("permits-old-line").textContent = `shutup-and-run config set allowlist ${at.windows ? "https://scripts.example.com/rpa/" : "ghcr.io/you/worker"} --apply`;
  note("permits-msg", "…");
  openDialog($("permits-dialog"));
  const r = await call("/api/permissions", { name: server });
  if (permits !== at) return;
  if (r.ok && r.data.ok) { note("permits-msg", ""); return paintPermits(r.data.answer); }
  // A server before it has no such route.
  if (r.data?.status === 404 && !r.data.answer?.code) { note("permits-msg", ""); $("permits-old").hidden = false; }
  else note("permits-msg", refusal(r.data, r.status), "bad");
}
function paintPermits(now) {
  permits.now = now;
  const { server, windows } = permits;
  $("permits-now").hidden = false;
  $("permits-images").textContent = windows ? T.permits_scripts : T.permits_images;
  $("permits-lead").textContent = [windows ? T.permits_lead_windows : T.permits_lead, now.quick_scripts ? T.permits_quick : ""].filter(Boolean).join(" ");
  $("permits-list").innerHTML = now.allowlist.map((entry) => `<li class="row"><span class="mono">${esc(entry)}</span>
    <button type="button" class="small" data-permit-out="${esc(entry)}" aria-label="${esc(fmt(T.permits_out_of, entry))}">${esc(T.remove)}</button></li>`).join("") || `<li class="muted">${esc(T.permits_none)}</li>`;
  $("permits-new").textContent = windows ? T.permits_new_windows : T.permits_new;
  const field = $("permits-add").elements.entry;
  field.placeholder = windows ? "https://scripts.example.com/rpa/" : "ghcr.io/you/worker";
  // The other servers of the same system that know how.
  const ticked = new Set([...$("permits-also").querySelectorAll("input:checked")].map((el) => el.value));
  const others = inOrder(state.servers.filter((s) => s.name !== server && s.health?.machine?.profile === "server"
    && onWindows(s) === windows && atLeast(s.health.version, PERMITS_SINCE)));
  $("permits-also").innerHTML = others.length ? `<span class="small">${esc(T.permits_also)}</span>` + others.map((s) =>
    `<label class="choice"><input type="checkbox" name="also" value="${esc(s.name)}"${ticked.has(s.name) ? " checked" : ""}> <span>${systemMark(s)}${esc(serverName(s))}</span></label>`).join("") : "";
  $("permits-machine").hidden = !windows;
  if (!windows) return;
  $("permits-restart").checked = now.remote_restart;
  $("permits-desktop").checked = now.desktop_view;
  $("permits-desktop-on").hidden = !now.desktop_prepared;
  $("permits-vnc").hidden = now.desktop_prepared;
  $("permits-line").value = DESKTOP_LINE;
  const without = inOrder(state.servers.filter((s) => s.name !== server && s.health?.desktop_prepared === false)).map(serverName);
  $("permits-others").textContent = without.length ? fmt(T.permits_others, without.join(", ")) : "";
}
/** One change on one server; what it said when it was refused, else null. */
export async function setPermits(server, change) {
  const r = await call("/api/permissions/set", { name: server, ...change });
  if (r.ok && r.data.ok) { if (permits?.server === server) paintPermits(r.data.answer); return null; }
  return { code: r.data?.answer?.code, repeats: r.data?.answer?.repeats || [], apps: r.data?.answer?.apps || [], text: refusal(r.data, r.status) };
}
$("permits-add").addEventListener("submit", async (event) => {
  event.preventDefault();
  const at = permits, field = $("permits-add").elements.entry, entry = field.value.trim();
  const names = [at.server, ...[...$("permits-also").querySelectorAll("input:checked")].map((el) => el.value)];
  const button = $("permits-add").querySelector("button");
  button.disabled = true;
  const wrong = [];
  for (const name of names) {
    const no = await setPermits(name, { add: [entry] });
    if (no) wrong.push(`${shownName(name)}: ${no.text}`);
  }
  button.disabled = false;
  if (permits !== at) return;
  if (!wrong.length) $("permits-add").reset();
  if (!wrong.length) for (const el of $("permits-also").querySelectorAll("input")) el.checked = false;
  note("permits-msg", wrong.length ? wrong.join(" · ") : names.length > 1 ? fmt(T.permits_let_many, entry, names.length) : fmt(T.permits_let_one, entry), wrong.length ? "bad" : "ok");
});
$("permits-list").addEventListener("click", async (event) => {
  const entry = event.target.closest("[data-permit-out]")?.dataset.permitOut, at = permits;
  if (!entry) return;
  if (!(await ask({ text: fmt(T.confirm_permits_out, entry, shownName(at.server)), ok: T.remove, danger: true }))) return;
  let no = await setPermits(at.server, { remove: [entry] });
  if (no?.code === "PERMISSION_IN_USE") {
    const rows = state.servers.find((s) => s.name === at.server)?.repeats?.repeats || [];
    const named = no.repeats.map((x) => rows.find((r) => r.id === x.id)?.label || x.job_key || x.image);
    if (!(await ask({ text: fmt(T.confirm_permits_used, entry), details: [...named, ...no.apps.map((a) => `${T.apps_link}: ${a.name}`)].join("\n"), ok: T.permits_out_anyway, danger: true }))) return;
    no = await setPermits(at.server, { remove: [entry], force: true });
  }
  if (permits === at) note("permits-msg", no ? no.text : fmt(T.permits_out, entry), no ? "bad" : "ok");
});
for (const [id, key] of [["permits-restart", "remote_restart"], ["permits-desktop", "desktop_view"]]) {
  $(id).addEventListener("change", async () => {
    const at = permits, on = $(id).checked;
    if (key === "desktop_view" && on && !(await ask({ text: fmt(T.confirm_permits_desktop, shownName(at.server)), ok: T.permits_turn_on }))) { $(id).checked = false; return; }
    const no = await setPermits(at.server, { [key]: on });
    if (permits !== at) return;
    if (no) $(id).checked = !on;
    note("permits-msg", no ? no.text : T.permits_saved, no ? "bad" : "ok");
    refresh();
  });
}
$("permits-line-copy").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText(DESKTOP_LINE); note("permits-msg", T.env_copied, "ok"); } catch (_) { $("permits-line").select(); }
});
$("permits-close").addEventListener("click", () => $("permits-dialog").close());
$("permits-dialog").addEventListener("close", () => { permits = null; });
/** What lets this image in: its repository, or the script's own address. */
export const permitFor = (image, windows) => windows ? image.split("#")[0] : image.split("@")[0].replace(/:[^:/]+$/, "");
