// What every part of the monitor's page shares: the state last read, who is
// selected, and how a server, a job and a time are said. It imports no other
// part, so it is whole before any of them runs.
import { $, bytes, esc, fmt, LANG, notify, onUnauthorized, request, span, store, texts } from "/ui/core.js";

export const T = texts("monitor");
export function download(blob, name) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  document.body.appendChild(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}
// Rows as CSV, for a spreadsheet. A text that starts like a formula gets a
// quote first, so opening the file runs nothing.
export function csv(rows, cols) {
  const cell = (v) => {
    if (v == null) return "";
    let t = String(v);
    if (typeof v === "string" && /^[=+\-@\t\r]/.test(t)) t = "'" + t;
    return /[",\r\n;]/.test(t) ? `"${t.replace(/"/g, '""')}"` : t;
  };
  return [cols.join(","), ...rows.map((r) => cols.map((c) => cell(r[c])).join(","))].join("\r\n") + "\r\n";
}
export let state = null;
export const setState = (value) => { state = value; };
let stateReceivedAt = performance.now();
export const setStateReceivedAt = (value) => { stateReceivedAt = value; };
export function stale(s) { return !s.ok_at || !s.health || s.stale || (state.now + (performance.now() - stateReceivedAt) / 1000 - s.ok_at > 45); }
// A link to one server (0.4.3): an agent's answer gives it, `#server=NAME`,
// which a sign-in on the way keeps.
const asked = new URLSearchParams(location.hash.slice(1)).get("server");
if (asked) { store.set("monitor.selected", asked); history.replaceState(null, "", location.pathname + location.search); }
export let selected = asked || store.get("monitor.selected");
export const setSelected = (value) => { selected = value; };
export let editing = null;
export const setEditing = (value) => { editing = value; };
export const serverName = (server) => server.display_name || server.name;
// The name the cards show, for a server known here by its name.
export const shownName = (name) => serverName(state.servers?.find((s) => s.name === name) || { name });
export let renderedAdmin = null;
export const setRenderedAdmin = (value) => { renderedAdmin = value; };
export let adminBusy = false;
export const setAdminBusy = (value) => { adminBusy = value; };

// Every action is a POST to this process. On the web panel a session that
// ended sends the page to the sign-in.
if (document.querySelector("#web-link")) onUnauthorized(() => location.assign("/login?to=" + encodeURIComponent("/" + location.hash)));
export async function call(path, body) {
  const r = await request(path, { method: "POST", body });
  if (r.status === 0) r.data.error = T.local_down;
  return r;
}

// A Windows server (0.2.51): `os` since 0.3.13, only one of them has a desktop.
export const onWindows = (s) => s?.health?.machine?.os === "windows" || !!s?.health?.desktop;
// What a server runs on, `null` before its /health said it (0.3.13).
export const system = (s) => onWindows(s) ? "windows" : s?.health?.machine?.os || null;
// Its mark beside the name: Windows' four panes, or the penguin.
export const SYSTEM_MARKS = {
  windows: '<path d="M1 3.1 6.9 2.3v5.3H1zM7.9 2.1 15 1.1v6.5H7.9zM1 8.6h5.9v5.3L1 13.1zM7.9 8.6H15v6.4l-7.1-1z"/>',
  linux: '<path fill-rule="evenodd" d="M8 .8c-2 0-3.1 1.5-3.1 3.4 0 1.7-.2 2.5-1.2 4-.9 1.3-1.4 2.6-1 3.8L1.4 13c-.6.5-.3 1.3.5 1.5l2.6.7c.6.1 1.1-.1 1.4-.6h4.2c.3.5.8.7 1.4.6l2.6-.7c.8-.2 1.1-1 .5-1.5L13.3 12c.4-1.2-.1-2.5-1-3.8-1-1.5-1.2-2.3-1.2-4C11.1 2.3 10 .8 8 .8zM6.7 3.3a.7.8 0 1 1 0 1.6.7.8 0 0 1 0-1.6zm2.6 0a.7.8 0 1 1 0 1.6.7.8 0 0 1 0-1.6zM8 5.3l1.5.8L8 7.1 6.5 6.1zM8 8c1.7 0 2.7 1.5 2.7 3.2 0 1.3-1 2.2-2.7 2.2s-2.7-.9-2.7-2.2C5.3 9.5 6.3 8 8 8z"/>',
};
export function systemMark(s) {
  const os = system(s), name = { windows: "Windows", linux: "Linux" }[os];
  return name ? `<svg class="system" viewBox="0 0 16 16" role="img" aria-label="${name}"><title>${name}</title>${SYSTEM_MARKS[os]}</svg>` : "";
}
// The same, with TightVNC: Windows asks for an administrator, once.
export const DESKTOP_LINE = '$env:SHUTUP_AND_RUN_DESKTOP = "1"; irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex';
export const WINDOWS_LINE = "irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex";

// Where a server is among the others (0.4.14): Linux first, then Windows,
// each by name, and never by what it is doing. The system each one last said
// is remembered here, so one that does not answer stays where it was.
const SYSTEMS = "monitor.systems";
let systems = {};
try { systems = JSON.parse(store.get(SYSTEMS)) || {}; } catch { /* as if none */ }
const byName = new Intl.Collator(LANG, { numeric: true, sensitivity: "base" }).compare;
export function inOrder(servers) {
  const said = Object.fromEntries(servers.map((s) => [s.name, system(s) || systems[s.name]]).filter(([, os]) => os));
  if (JSON.stringify(said) !== JSON.stringify(systems)) store.set(SYSTEMS, JSON.stringify(systems = said));
  const group = (s) => ({ linux: 0, windows: 1 })[said[s.name]] ?? 2;
  return [...servers].sort((a, b) => group(a) - group(b) || byName(serverName(a), serverName(b)) || byName(a.name, b.name));
}

// What a server should run: the newest release when the monitor knows of one
// after its own (`latest`, 0.3.15), else the monitor's own.
export const newest = () => state.latest || state.version;

// The servers that can update themselves when asked: a Windows one from
// 0.3.14 on, any other from 0.2.68.
export const updatable = (s) => s.health?.machine?.profile === "server" && !s.stopped && !s.code
  && atLeast(s.health.version, onWindows(s) ? "0.3.14" : "0.2.68");
export const waiting = (phase) => ["queued", "emptying", "updating"].includes(phase);
export const cleanable = (s) => s.health?.machine?.profile === "server" && s.binding && !s.stopped && !s.code;

// An answer to what the person did: a notice in the corner (ui/core.js).
export const flash = (text, cls) => notify(text, cls || "ok");

export function machineProblem(machine = {}) {
  const { shortage, disk_free_bytes, min_free_disk_bytes, memory_available_bytes, min_free_memory_bytes } = machine ?? {};
  if (disk_free_bytes != null && disk_free_bytes < min_free_disk_bytes) return T.disk_minimum;
  if (memory_available_bytes != null && memory_available_bytes < min_free_memory_bytes) return T.memory_minimum;
  return shortage ? fmt(T.shortage, shortage.resource, bytes(shortage.free_bytes), bytes(shortage.needed_bytes)) : "";
}

export function partialReadings(s) {
  return [
    (s.repeats_failed || (s.health?.repeats > 0 && !Array.isArray(s.repeats?.repeats))) && T.partial_repeats,
    s.ended_failed && !s.ended_unsupported && T.partial_ended,
    s.diagnostics_failed && T.partial_diag,
  ].filter(Boolean);
}

export const age = at => at ? fmt(T.ago_short, span(Math.max(0, state.now - at))) : "–";

// A reading the page may count on: answered, recent, not stopped.
export const fresh = (s) => !s.code && !!s.health && !stale(s);
export const jobName = (j) => j.label || j.job_key || j.image || j.id;
const HOUR = 3600;
// What failed in the last hour, from the last ENDED_READ ended jobs the
// server gave (`monitor::ENDED_PATH`); partial when all of them ended
// within the hour, as the hour may hold more.
export const ENDED_READ = 100;
export const failedHour = (s) => (s.ended?.jobs || []).filter((j) => isBad(j) && j.ended_at >= state.now - HOUR);
export const hourPartial = (s) => {
  const jobs = s.ended?.jobs || [];
  return jobs.length >= ENDED_READ && jobs.every((j) => j.ended_at >= state.now - HOUR);
};
// A count in words: the key's `_one` form for one, when it has one.
export const counted = (key, n, ...rest) => fmt(T[n === 1 && T[key + "_one"] ? key + "_one" : key], n, ...rest);
export function nextStart(s) {
  const at = (s.repeats?.repeats || []).filter((r) => r.state !== "paused" && r.next_at > state.now).map((r) => r.next_at);
  return at.length ? Math.min(...at) : null;
}
// Observation's findings about one running job (OBSERVE_JOB_*): its mark.
export function jobFlags() {
  const flags = new Map();
  for (const f of state.observe?.findings || []) {
    if (!f.server || !f.job || f.acknowledged || f.severity === "notice") continue;
    const key = f.server + "\0" + f.job;
    flags.set(key, [...(flags.get(key) || []), codeTitle(f.code)]);
  }
  return flags;
}
export const flagMark = (titles) => titles?.length
  ? ` <span class="above-usual warn" title="${esc(titles.join(" · "))}">${esc(titles.length === 1 && titles[0] === codeTitle("OBSERVE_JOB_SILENT") ? titles[0] : T.above_usual)}</span>` : "";

// The machine's readings only where they near its minimum.
export function lowRoom(m) {
  const near = (free, min, k) => free != null && min && free >= min && free < 2 * min ? fmt(T[k], bytes(free)) : "";
  return [near(m.disk_free_bytes, m.min_free_disk_bytes, "card_disk_low"), near(m.memory_available_bytes, m.min_free_memory_bytes, "card_ram_low")].filter(Boolean);
}

// A server's labels as chips (0.4.12): first those that let something in, each
// with its colour; dashed when the server does not run them, whatever it says.
const LETS_IN = ["scripts", "sandbox", "apps"];
export function labelChips(server, most = Infinity) {
  const all = [...(server.labels || [])].sort((a, b) => LETS_IN.includes(b) - LETS_IN.includes(a));
  const chip = (label) => {
    const known = LETS_IN.includes(label);
    const off = known && server.health && (server.health.quick_scripts !== true || (label === "apps" && !server.health.apps));
    const title = known ? T["label_" + label] + (off ? " " + T.label_off : "") : label;
    return `<span class="label-chip${known ? " " + label : ""}${off ? " off" : ""}" title="${esc(title)}">${esc(label)}</span>`;
  };
  const rest = all.slice(most);
  return all.slice(0, most).map(chip).join("") + (rest.length ? `<span class="label-chip more" title="${esc(rest.join(", "))}">+${rest.length}</span>` : "");
}

export let selectionEpoch = 0;
export const setSelectionEpoch = (value) => { selectionEpoch = value; };

// ---- ended jobs: the polled 20, or more on request; filtered here

export const resultOf = j => j.reason === "launcher_kill" ? "cancelled" :
  j.reason === "exited" && j.exit_code === 0 && !j.oom_killed ? "ok" : "failed";
export const isBad = j => resultOf(j) === "failed";
// 0.3.0: what an ending means and the next step, for one that went wrong.
export function endHint(j) {
  if (j.oom_killed) return T.end_hint_oom;
  if (j.reason === "exited") return j.exit_code ? fmt(T.end_hint_exit, j.exit_code) : "";
  return T["end_hint_" + j.reason] || "";
}
export const outcome = (j) => [j.reason ?? "–", j.oom_killed ? "OOM" : null, j.exit_code != null ? `${T.exit} ${j.exit_code}` : null].filter(Boolean).join(" · ");

// A server of 0.2.67 or later lists up to 2000 ended jobs; before, 500.
export function atLeast(version, min) {
  if (!version) return false;
  const a = String(version).split(".").map(Number), b = min.split(".").map(Number);
  for (let i = 0; i < 3; i++) if ((a[i] || 0) !== (b[i] || 0)) return (a[i] || 0) > (b[i] || 0);
  return true;
}

export function note(id, text, cls) { const el = $(id); el.className = "small " + (cls || "muted"); el.textContent = text; }
export const codeTitle = (code) => (T.observe_codes || {})[code] || T.codes[code] || code;
