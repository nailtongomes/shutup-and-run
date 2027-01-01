// What a click on the page does, and the form of a server.
import { $, ask, fmt, notify, openDialog, pauseFor, pauseSecs, stamp, store } from "/ui/core.js";
import { manageTask, pauseRepeat } from "/page/tasks.js";
import { call, editing, flash, onWindows, selected, setEditing, setSelected, shownName, state, T, updatable,
  WINDOWS_LINE } from "/page/state.js";
import { openSnap, recoverFrom } from "/page/snapshot.js";
import { openPanel } from "/page/server.js";
import { openScripts, paintSaved, readScripts, scriptForm, scripts } from "/page/scripts.js";
import { moveAct, openMove } from "/page/repeats.js";
import { openRepeatEnvironment } from "/page/repeat_edit.js";
import { makeAgain, openPush, reuse } from "/page/push.js";
import { openPermits } from "/page/permits.js";
import { openLog } from "/page/log.js";
import { moveTo, paintView, panelUpdate, refresh, render, renderNotices, rollout, selectServer, serverView,
  setServerView, setWorkAll, showTile, wholeFleet, workAll } from "/page/fleet.js";
import { openFiles } from "/page/files.js";
import { endedChanged, endedCsv, endedPrefs, showShort, sorts } from "/page/ended.js";
import { takeScreen } from "/page/desktop.js";
import { cancelMany, csvOut, newRun, track } from "/page/burst.js";
import { runServerAdmin } from "/page/admin.js";

const field = (name) => $("server-form").elements.namedItem(name);

// ---- actions

document.addEventListener("click", async (event) => {
  const el = event.target.closest("button");
  if (!el) return;
  const d = el.dataset;
  if (d.select) {
    if (selectServer(d.select)) moveTo($("detail"));
  } else if (d.pushServer) {
    if (selectServer(d.pushServer)) openPush();
  } else if (d.view) {
    setServerView(d.view);
    store.set("monitor.view", serverView);
    paintView();
  } else if (d.tile) {
    showTile(d.tile);
  } else if (d.workAll) {
    setWorkAll(d.workAll === "true");
    render();
    if (!workAll) moveTo($("fleet-work"));
  } else if (d.wholeFleet !== undefined) {
    wholeFleet("fleet-work");
  } else if (d.maintenance && selectServer(d.maintenance)) {
    openPanel("server-admin-card");
    moveTo($("server-admin-card").querySelector("summary"));
    await runServerAdmin("checks");
  } else if (d.capacity && selectServer(d.capacity)) {
    openPanel("server-admin-card");
    moveTo($("server-admin-card").querySelector("summary"));
    await runServerAdmin("capacity");
  } else if (d.cleanup && selectServer(d.cleanup)) {
    // From a line about its disk (0.3.15): its panel, and the same question.
    openPanel("server-admin-card");
    moveTo($("server-admin-card").querySelector("summary"));
    await runServerAdmin("cleanup");
  } else if (d.panel) {
    const open = !$(d.panel).open;
    openPanel(d.panel, open);
    if (open) $(d.panel).scrollIntoView({ behavior: "smooth", block: "nearest" });
  } else if (d.openObservation !== undefined) {
    $("observe-card").open = true;
    moveTo($("observe-card").querySelector("summary"));
  } else if (d.fleet) {
    await manageTask(d.machine, d.fleet);
  } else if (d.cancel) {
    const server = d.server || selected;
    // Its name and short id, never the 64 characters (0.3.9).
    const job = d.name && d.name !== d.cancel ? d.name : String(d.cancel).slice(0, 12);
    if (!(await ask({ text: fmt(T.confirm_cancel, job, String(d.cancel).slice(0, 12), shownName(server)), ok: T.do_cancel, cancel: T.keep, danger: true }))) return;
    el.disabled = true;
    const r = await call("/api/cancel", { name: server, id: d.cancel });
    flash(r.ok ? fmt(T.cancelled, job) : [r.data.error, r.data.hint].filter(Boolean).join(" — "), r.ok ? "ok" : "bad");
    setTimeout(refresh, 1500);
  } else if (d.stopRepeat) {
    const server = selected;
    // Whether it can be made again from here is said before it is stopped.
    const sent = await call("/api/reuse", { name: server, ids: [d.stopRepeat] });
    const text = fmt(T.confirm_stop_repeat, d.name, String(d.stopRepeat).slice(0, 12), shownName(server)) + " " + (sent.ok && sent.data.found ? T.stop_repeat_kept : T.stop_repeat_lost);
    if (!(await ask({ text, ok: T.stop_repeat, cancel: T.keep, danger: true, typed: d.name }))) return;
    el.disabled = true;
    const r = await call("/api/repeats/stop", { name: server, id: d.stopRepeat });
    // A transport failure does not mean DELETE failed. Only read back state.
    const check = await call("/api/repeats/check", { name: server, id: d.stopRepeat });
    const confirmed = check.ok && check.data.repeat_removed === true && check.data.job_ended === true;
    const message = confirmed ? T.repeat_confirmed : check.ok && check.data.repeat_removed === true ? T.repeat_removed_only : T.repeat_unknown;
    flash(message + (!r.ok ? confirmed ? ` [${r.data.request_id || r.status}]` : ` ${r.data.error || ""}` : ""), confirmed ? "ok" : "warn");
    el.disabled = false;
    setTimeout(refresh, 1500);
  } else if (d.again) {
    await makeAgain(selected, d.again);
  } else if (d.recover) {
    recoverFrom(d.recover);
  } else if (d.manage) {
    await manageTask(selected,d.manage);
  } else if (d.moveRepeat) {
    openMove(selected, d.moveRepeat);
  } else if (d.move) {
    await moveAct(d.of, d.move, d.act);
  } else if (d.pauseRepeat) {
    await pauseRepeat(selected, d.pauseRepeat);
  } else if (d.copyUpdate) {
    try { await navigator.clipboard.writeText(panelUpdate()); flash(T.env_copied); } catch { flash(panelUpdate(), "warn"); }
  } else if (d.seen) {
    store.set(d.seen, d.value);
    renderNotices();
  } else if (d.snapshotNow) {
    $("export").click();
  } else if (d.editRepeat) {
    await openRepeatEnvironment(selected, d.editRepeat);
  } else if (d.runRepeat) {
    const server = selected;
    const name = d.name || String(d.runRepeat).slice(0, 12);
    if (!(await ask({ text: fmt(T.confirm_run_repeat, name, String(d.runRepeat).slice(0, 12), shownName(server)), ok: T.run_repeat, cancel: T.keep }))) return;
    el.disabled = true;
    const r = await call("/api/repeats/run", { name: server, id: d.runRepeat });
    const answer = (r.data && r.data.answer) || {};
    const done = r.ok && r.data.ok;
    flash(done ? fmt(T.repeat_run, name) : [answer.error || r.data.error, r.data.hint].filter(Boolean).join(" — "), done ? "ok" : "bad");
    setTimeout(refresh, 1500);
  } else if (d.reuse !== undefined) {
    reuse(d.reuse, d.repeat);
  } else if (d.screen) {
    const server = d.server || selected;
    if (!(await ask({ text: fmt(T.confirm_screen, d.name && d.name !== d.screen ? d.name : String(d.screen).slice(0, 12), shownName(server)), ok: T.take_control }))) return;
    takeScreen(server, d.screen, el);
  } else if (d.permits) {
    openPermits(d.permits);
  } else if (d.files) {
    openFiles(d.files);
  } else if (d.scripts) {
    openScripts(d.scripts);
  } else if (d.scriptRun !== undefined) {
    scriptForm(scripts.list[Number(d.scriptRun)]?.image);
  } else if (d.scriptUndo !== undefined) {
    const { server, list, visit } = scripts;
    const script = list[Number(d.scriptUndo)];
    if (!script || !(await ask({ text: fmt(T.confirm_script_undo, script.name, shownName(server)), ok: T.scripts_undo }))) return;
    el.disabled = true;
    const r = await call("/api/scripts/undo", { name: server, image: script.image });
    if (r.ok && r.data.ok) flash(fmt(T.scripts_undone, script.name));
    else flash([r.data.error, r.data.hint].filter(Boolean).join(" — "), "bad");
    el.disabled = false;
    if (visit === scripts.visit) readScripts(visit);
  } else if (d.scriptSaved) {
    const saved = state.templates.find((t) => t.name === d.scriptSaved);
    if (saved) scriptForm(saved.request.image, saved);
  } else if (d.scriptDelete) {
    if (!(await ask({ text: fmt(T.confirm_script_delete, d.scriptDelete), ok: T.scripts_delete, danger: true }))) return;
    const r = await call("/api/templates/remove", { name: d.scriptDelete });
    if (!r.ok) flash(r.data.error, "bad");
    await refresh();
    paintSaved();
  } else if (d.desktop) {
    const control = d.desktop === "control";
    if (control && !(await ask({ text: fmt(T.confirm_desktop, shownName(selected)), ok: T.desktop_control }))) return;
    takeScreen(selected, null, el, { control });
  } else if (d.desktopEnd) {
    if (!(await ask({ text: T.confirm_desktop_end, ok: T.desktop_end }))) return;
    const r = await call("/api/desktop/close", { id: Number(d.desktopEnd) });
    // Closed meanwhile is closed too.
    if (r.ok || r.status === 404) flash(T.desktop_ended); else flash(r.data.error, "bad");
    refresh();
  } else if (d.screenOpen && state && state.screen) {
    takeScreen(state.screen.name, state.screen.id, el);
  } else if (d.screenClose) {
    await call("/api/screen/close", {});
    flash(T.screen_closed, "ok");
    refresh();
  } else if (d.retry) {
    const r = await call("/api/servers/retry", { name: d.retry });
    if (!r.ok) flash(r.data.error, "bad");
    setTimeout(refresh, 1500);
  } else if (d.remove) {
    if (!(await ask({ text: fmt(T.confirm_remove, shownName(d.remove)), ok: T.do_remove, danger: true, typed: shownName(d.remove) }))) return;
    const r = await call("/api/servers/remove", { name: d.remove });
    flash(r.ok ? "" : r.data.error, "bad");
    pausedLinks(r);
    refresh();
  } else if (d.log) {
    openLog(d.log, d.server);
  } else if (d.newRun !== undefined) {
    newRun();
  } else if (d.add !== undefined) {
    openForm(null);
  } else if (d.restore !== undefined) {
    $("import").click();
  } else if (d.cancelKey !== undefined) {
    const s = state.servers.find((x) => x.name === selected);
    const ids = ((s && s.jobs && s.jobs.jobs) || []).filter((j) => (j.concurrency_key ?? "") === d.cancelKey).map((j) => j.id);
    cancelMany(selected, ids, `concurrency_key ${d.cancelKey || T.no_key}`);
  } else if (d.cancelBurst !== undefined) {
    if (track) cancelMany(track.server, track.jobs.filter((j) => j.state === "waiting" || j.state === "running").map((j) => j.id), track.label);
  } else if (d.csv === "ended") {
    endedCsv(el);
  } else if (d.csv) {
    csvOut(d.csv);
  } else if (d.sort) {
    const [which, col] = d.sort.split(":");
    const s = sorts[which];
    if (s.col !== col) { s.col = col; s.dir = 1; } else if (s.dir > 0) s.dir = -1; else s.col = "";
    render();
  } else if (d.endedShort !== undefined) {
    showShort(true);
    $("ended-short").focus();
  } else if (d.find !== undefined) {
    endedPrefs.search = d.find; $("ended-search").value = d.find; endedChanged();
  } else if (d.fixImage) {
    $("image-name").value = d.fixImage;
    openPanel("tools-card");
    $("tools-card").scrollIntoView({ behavior: "smooth", block: "nearest" });
    $("image-pull").click();
  } else if (d.drain) {
    const draining = d.drain === "true";
    const server = d.machine || selected;
    // 0.4.8: a pause that ends by itself, on a server that knows how.
    const timed = draining && state.servers.find((s) => s.name === server)?.health?.draining_until !== undefined;
    const answer = await ask({ text: fmt(draining ? T.confirm_pause : T.confirm_resume, server), ok: draining ? T.pause : T.resume, choices: timed ? pauseFor() : undefined });
    if (!answer) return;
    const secs = timed ? pauseSecs(answer) : null;
    const r = await call("/api/drain", { name: server, draining, ...(secs ? { for_secs: secs } : {}) });
    flash(r.ok ? secs ? fmt(T.paused_until_ok, server, stamp(state.now + secs)) : fmt(draining ? T.paused_ok : T.resumed_ok, server) : [r.data.error, r.data.hint].filter(Boolean).join(" — "), r.ok ? "ok" : "bad");
    setTimeout(refresh, 800);
  } else if (d.restart) {
    // 0.4.1: the machine, when it empties; the same list as the updates.
    const used = state.servers.find((s) => s.name === selected)?.health?.slots_used || 0;
    return rollout([selected], fmt(T.confirm_restart, shownName(selected)) + (used ? "\n\n" + fmt(T.confirm_restart_busy, used) : ""), true);
  } else if (d.upgrade) {
    // 0.2.68: the server updates itself, on an idle machine only.
    const server = state.servers.find((s) => s.name === selected);
    const windows = onWindows(server), name = shownName(selected);
    // 0.3.15: a busy one is paused, waited for, updated and resumed.
    if (updatable(server) && server.health.slots_used > 0) return rollout([selected], fmt(T.confirm_when_empty, name, server.health.slots_used));
    if (!(await ask({ text: fmt(T.confirm_upgrade, name), ok: T.upgrade }))) return;
    el.disabled = true;
    const r = await call("/api/upgrade", { name: selected });
    const a = r.data.answer || {};
    if (r.ok && a.started) flash(fmt(T.upgrade_started, selected, a.version, a.latest));
    else if (r.ok) flash(fmt(T.upgrade_current, selected, a.latest));
    // A Windows server before 0.3.14 updates at the machine: its line, to copy.
    else if (windows && (a.code === "UPGRADE_UNAVAILABLE" || r.data.status === 404)) {
      if (await ask({ text: fmt(T.upgrade_windows, name), details: WINDOWS_LINE, ok: T.upgrade_windows_copy })) {
        try { await navigator.clipboard.writeText(WINDOWS_LINE); flash(T.upgrade_windows_copied); } catch (_) { flash(WINDOWS_LINE, "warn"); }
      }
    }
    // A server before 0.2.68 has no such route.
    else if ([404, 405, 501].includes(r.data.status)) flash(fmt(T.upgrade_old, selected), "warn");
    else if (a.code === "JOBS_RUNNING") { el.disabled = false; return rollout([selected], fmt(T.confirm_when_empty, name, a.running)); }
    else flash([a.error || (r.data.error !== "null" && r.data.error) || `HTTP ${r.data.status}`, r.data.hint].filter(Boolean).join(" — "), "bad");
    el.disabled = false;
    setTimeout(refresh, 800);
  } else if (d.kvRemove) {
    if (!(await ask({ text: fmt(T.kv_confirm_remove, d.kvRemove), ok: T.do_remove, danger: true }))) return;
    const r = await call("/api/kv/remove", { name: d.kvRemove });
    if (!r.ok) flash(r.data.error, "bad");
    refresh();
  } else if (d.share) {
    openSnap(d.share);
  } else if (d.edit) {
    openForm(state.servers.find((s) => s.name === d.edit));
  }
});

function openForm(server) {
  setEditing(server || null);
  const form = $("server-form");
  form.reset();
  $("form-title").textContent = server ? fmt(T.edit_title, server.name) : T.add_title;
  field("name").value = server ? server.name : "";
  field("name").readOnly = !!server;
  $("display-name-field").hidden = !server;
  field("display_name").value = server?.display_name || "";
  field("display_name").placeholder = server?.name || "";
  field("url").value = server ? server.url : "";
  // Only a panel starts small scripts (0.4.10).
  $("labels-field").hidden = !state.web;
  field("labels").value = (server?.labels || []).join(", ");
  field("fingerprint").value = server ? server.fingerprint : "";
  field("token").required = !server;
  $("token-note").textContent = server ? T.token_keep : T.token_new;
  $("form-error").hidden = true;
  openDialog($("form-dialog"));
}

$("server-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = event.target;
  const r = await call("/api/servers", {
    name: field("name").value, url: field("url").value, token: field("token").value, fingerprint: field("fingerprint").value,
    ...(editing ? { display_name: field("display_name").value } : {}),
    ...(state.web ? { labels: field("labels").value.split(",").map((l) => l.trim()).filter(Boolean) } : {}),
  });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("token").value = "";
  $("form-dialog").close();
  setSelected(field("name").value.trim()); store.set("monitor.selected", selected);
  pausedLinks(r);
  setTimeout(refresh, 800);
});

// The web panel's client links that a save or a removal paused (0.2.58).
function pausedLinks(r) {
  const paused = r.ok ? r.data.links_paused || [] : [];
  if (paused.length) notify(fmt(T.links_paused, paused.join(", ")), "warn");
}

$("read-fp").addEventListener("click", async () => {
  const form = $("server-form");
  const r = await call("/api/fingerprint", { url: field("url").value });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("fingerprint").value = r.data.fingerprint;
  $("form-error").textContent = fmt(T.fp_read, r.data.fingerprint);
  $("form-error").className = "warn small";
  $("form-error").hidden = false;
});

$("form-cancel").addEventListener("click", () => { $("server-form").token.value = ""; $("form-dialog").close(); });
$("add").addEventListener("click", () => openForm(null));
