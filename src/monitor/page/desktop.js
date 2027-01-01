// A job's screen, and a Windows server's desktop, each in a tab of its own.
import { fmt } from "/ui/core.js";
import { call, flash, shownName, T } from "/page/state.js";
import { refresh } from "/page/fleet.js";

// One job's screen at a time, in one tab of its own: taking another job's
// screen reuses that tab, and the monitor ends the connection before.
// A Windows server's desktop (`desktop`, web panel only) has a tab of its own
// per server: several stay open.
export async function takeScreen(server, id, el, desktop) {
  const tab = window.open("about:blank", desktop ? "_blank" : "shutup-and-run-screen");
  if (tab) tab.opener = null;
  el.disabled = true;
  const r = desktop ? await call("/api/desktop", { name: server, control: desktop.control }) : await call("/api/screen", { name: server, id });
  el.disabled = false;
  if (r.ok) {
    if (tab) tab.location.href = r.data.url;
    const taken = desktop ? fmt(T.desktop_open, shownName(server)) : fmt(T.screen_taken, String(id).slice(0, 12));
    flash(tab ? taken : fmt(T.screen_popup, r.data.url), tab ? "ok" : "warn");
  } else {
    if (tab) tab.close();
    flash([r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad");
  }
  refresh();
}
