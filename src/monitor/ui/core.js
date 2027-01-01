import { requestJson } from "/ui/net.js";
// shutup-and-run monitor: what every page shares (the monitor, the web
// panel's sign-in, links and client view). The texts, a few formats, the
// requests, the notices, the confirmations, the language and the theme.
// No library, nothing from outside: the pages' CSP is 'self'.
import I18N from "/ui/i18n.js";

/** localStorage that a private window or a blocked one does not break. */
export const store = {
  get(key) { try { return localStorage.getItem(key); } catch { return null; } },
  set(key, value) { try { if (value == null) localStorage.removeItem(key); else localStorage.setItem(key, value); } catch { /* not kept */ } },
};

/** The person's choice on this browser, else the page's (the server's language). */
export const LANG = (store.get("monitor.lang") || document.documentElement.dataset.lang) === "pt" ? "pt" : "en";
const LOCALE = LANG === "pt" ? "pt-BR" : "en";
const C = I18N[LANG].common;

/** One page's texts: the shared ones, then its own section of i18n.json. */
export function texts(page) {
  document.documentElement.lang = LOCALE;
  return { ...C, ...I18N[LANG][page] };
}

export const $ = (id) => document.getElementById(id);
export const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
/** Each {} in turn takes the next argument. */
export const fmt = (text, ...args) => { let i = 0; return String(text).replace(/\{\}/g, () => String(args[i++] ?? "")); };

export function bytes(n) {
  if (n == null || isNaN(n)) return "–";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0; let v = Number(n);
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++; }
  return (i >= 3 ? v.toFixed(1) : Math.round(v)) + " " + units[i];
}
export function span(secs) {
  secs = Math.max(0, Math.round(secs));
  const h = Math.floor(secs / 3600), m = Math.floor((secs % 3600) / 60), s = secs % 60;
  if (h) return `${h}h ${String(m).padStart(2, "0")}m`;
  if (m) return `${m}m ${String(s).padStart(2, "0")}s`;
  return `${s}s`;
}
export const clock = (unix) => new Date(unix * 1000).toLocaleTimeString(LOCALE, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
// A time with its day when it is not today's (0.2.67: ended jobs span days).
export function stamp(unix) {
  const d = new Date(unix * 1000);
  if (d.toDateString() === new Date().toDateString()) return clock(unix);
  return d.toLocaleString(LOCALE, { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
}
export const when = (unix) => (unix ? new Date(unix * 1000).toLocaleString(LOCALE) : "–");
export const iso = (unix) => (unix ? new Date(unix * 1000).toISOString() : null);

let unauthorized = null;
/** What a 401 does on this page: the administrator's pages go to /login. */
export const onUnauthorized = (fn) => { unauthorized = fn; };

/**
 * One request to this page's own server. Never throws: `ok` is false on a
 * network error (status 0), an error status, or a body with `ok: false`.
 */
export async function request(path, { method, body } = {}) {
  const options = { method: method ?? (body === undefined ? "GET" : "POST"), cache: "no-store", headers: { "accept-language": LANG } };
  if (body !== undefined) {
    options.headers["content-type"] = "application/json";
    options.body = JSON.stringify(body);
  }
  const result = await requestJson(path, options, C);
  if (result.status === 401 && unauthorized) unauthorized();
  return result;
}

/** The body of a POST's answer, or null after saying what went wrong. */
export async function post(path, body) {
  const r = await request(path, { body });
  if (!r.ok) { if (r.status !== 401) notify(r.data.error, "bad"); return null; }
  return r.data;
}

/** Whether `text` was copied; where the browser does not allow it, `box` is left selected. */
export async function copy(text, box) {
  try { await navigator.clipboard.writeText(text); return true; } catch { box?.select(); return false; }
}

/**
 * A file as the body of one request, with `said(percent)` as it goes. Never
 * throws, and answers as `request` does.
 */
export function putFile(method, path, file, headers, said) {
  return new Promise((done) => {
    const ask = new XMLHttpRequest();
    ask.open(method, path);
    ask.setRequestHeader("accept-language", LANG);
    ask.setRequestHeader("content-type", "application/octet-stream");
    for (const [name, value] of Object.entries(headers)) ask.setRequestHeader(name, value);
    ask.responseType = "text";
    ask.upload.addEventListener("progress", (e) => { if (e.lengthComputable) said(Math.floor(e.loaded * 100 / e.total)); });
    ask.addEventListener("loadend", () => {
      let data = null;
      try { data = JSON.parse(ask.responseText); } catch { /* not this panel's: a proxy's page */ }
      done({ ok: ask.status >= 200 && ask.status < 300 && data?.ok === true, status: ask.status, data: data || { error: ask.status ? "" : C.offline } });
    });
    ask.send(file);
  });
}

/**
 * `fn` now and then every `secs` seconds (a number, or a function that
 * gives it), only while the page is shown: a tab in the background, a
 * phone's locked screen, asks nothing (0.2.62). Shown again, it runs at
 * once. One run at a time.
 */
export function every(fn, secs) {
  let timer = null;
  let running = false;
  const tick = async () => {
    clearTimeout(timer);
    timer = null;
    if (document.hidden || running) return;
    running = true;
    try { await fn(); } finally { running = false; }
    if (!document.hidden) timer = setTimeout(tick, (typeof secs === "function" ? secs() : secs) * 1000);
  };
  document.addEventListener("visibilitychange", () => { if (!document.hidden) tick(); });
  tick();
}

let tray = null;
/**
 * A notice in the corner that never moves the page. An answer that went
 * well goes by itself; a warning or an error stays until it is closed. A
 * `key` replaces the notice of that key, and `notify("", …, { key })` takes
 * it away.
 */
export function notify(text, kind = "ok", { key, sticky } = {}) {
  if (key) dismiss(key);
  if (!text) return null;
  if (!tray) {
    tray = document.createElement("div");
    tray.className = "toasts";
    tray.setAttribute("aria-live", "polite");
    document.body.append(tray);
  }
  const box = document.createElement("div");
  box.className = "toast " + (kind || "ok");
  box.setAttribute("role", kind === "bad" ? "alert" : "status");
  if (key) box.dataset.key = key;
  const p = document.createElement("p");
  p.textContent = text;
  const x = document.createElement("button");
  x.type = "button";
  x.textContent = "×";
  x.title = C.close;
  x.setAttribute("aria-label", C.close);
  x.addEventListener("click", () => box.remove());
  box.append(p, x);
  tray.append(box);
  while (tray.children.length > 5) tray.firstElementChild.remove();
  if (!(sticky ?? (kind === "bad" || kind === "warn"))) setTimeout(() => box.remove(), 6000);
  return box;
}
export function dismiss(key) {
  for (const box of tray?.querySelectorAll(".toast") ?? []) if (box.dataset.key === key) box.remove();
}

/**
 * Opens a dialog with its X at the top right (0.3.11), which does what the
 * dialog's own Close or Cancel does (`data-close`). It is out of the way
 * while the dialog opens, so the first field takes the focus.
 */
export function openDialog(dialog) {
  let x = dialog.querySelector(":scope > .dialog-x");
  if (!x) {
    x = document.createElement("button");
    x.type = "button";
    x.className = "dialog-x";
    x.textContent = "×";
    x.title = C.close;
    x.setAttribute("aria-label", C.close);
    x.addEventListener("click", () => {
      const own = dialog.querySelector("[data-close]");
      if (own) own.click(); else dialog.close("");
    });
    dialog.prepend(x);
  }
  x.inert = true;
  if (!dialog.open) dialog.showModal();
  x.inert = false;
}

/**
 * A confirmation that does not block the page. `text` up to its first blank
 * line is the title, the rest the explanation; `details` is shown as it is
 * (ids, a summary). With `input`, it asks for one value and answers it.
 * With `typed`, OK waits until that word or name is typed: for what cannot
 * be taken back, or takes many with it. Keep it for those, or it is typed
 * without being read.
 * With `choices` (`[value, words]`), it answers the value of the one chosen.
 * Answers false when cancelled (the button, Esc or a click outside).
 * `danger` paints the action red and starts on Cancel.
 */
export function ask({ text = "", title, details, ok = C.ok, cancel = C.cancel, danger = false, input, typed, choices } = {}) {
  // The title ends at the first blank line, else after the first question.
  text = String(text);
  let cut = text.indexOf("\n\n"), skip = 2;
  if (cut < 0) { cut = text.indexOf("? "); skip = 1; if (cut >= 0) cut += 1; }
  const head = title ?? (cut < 0 ? text : text.slice(0, cut));
  const rest = title != null ? text : cut < 0 ? "" : text.slice(cut + skip).trim();
  const dialog = document.createElement("dialog");
  dialog.className = "ask" + (danger ? " danger" : "");
  const form = document.createElement("form");
  form.method = "dialog";
  const h = document.createElement("h2");
  h.textContent = head;
  form.append(h);
  if (rest) { const p = document.createElement("p"); p.textContent = rest; form.append(p); }
  if (details) { const pre = document.createElement("pre"); pre.textContent = details; form.append(pre); }
  let field = null;
  if (input || typed) {
    const label = document.createElement("label");
    const name = document.createElement("span");
    name.textContent = typed ? fmt(C.type_to_confirm, typed) : input.label ?? "";
    field = document.createElement("input");
    field.value = input?.value ?? "";
    if (typed) { field.dataset.typed = typed; field.autocapitalize = "off"; }
    field.required = true;
    field.autocomplete = "off";
    field.spellcheck = false;
    label.append(name, field);
    form.append(label);
  }
  if (choices) {
    const set = document.createElement("fieldset");
    set.className = "choices";
    set.setAttribute("aria-label", head);
    for (const [value, words] of choices) {
      const label = document.createElement("label");
      const radio = document.createElement("input");
      radio.type = "radio";
      radio.name = "choice";
      radio.value = value;
      radio.checked = value === choices[0][0];
      label.append(radio, " " + words);
      set.append(label);
    }
    form.append(set);
  }
  const actions = document.createElement("div");
  actions.className = "actions";
  const no = document.createElement("button");
  no.type = "button";
  no.dataset.close = "";
  no.textContent = cancel;
  const yes = document.createElement("button");
  yes.type = "submit";
  yes.value = "yes";
  yes.textContent = ok;
  yes.className = danger ? "danger solid" : "primary";
  if (typed) {
    const plain = (s) => s.trim().replace(/\s+/g, " ").toLowerCase();
    yes.disabled = true;
    field.addEventListener("input", () => { yes.disabled = plain(field.value) !== plain(typed); });
  }
  actions.append(no, yes);
  form.append(actions);
  dialog.append(form);
  document.body.append(dialog);
  return new Promise((resolve) => {
    no.addEventListener("click", () => dialog.close(""));
    // A click on the backdrop lands on the dialog itself, outside the form.
    dialog.addEventListener("click", (e) => { if (e.target === dialog) dialog.close(""); });
    dialog.addEventListener("close", () => {
      const yesSaid = dialog.returnValue === "yes";
      const chosen = form.querySelector("[name=choice]:checked")?.value;
      dialog.remove();
      resolve(yesSaid ? chosen ?? (field ? field.value.trim() : true) : false);
    });
    openDialog(dialog);
    (field ?? (danger ? no : yes)).focus();
  });
}

/** How long a pause lasts, for `ask`'s `choices` (0.4.8). */
export const pauseFor = () => [["3600", C.for_1h], ["14400", C.for_4h], ["tomorrow", C.until_tomorrow], ["forever", C.until_resume]];
/** The choice in seconds; `null` until someone resumes. */
export function pauseSecs(choice) {
  if (choice === "forever") return null;
  if (choice !== "tomorrow") return Number(choice);
  const at = new Date();
  at.setDate(at.getDate() + 1);
  at.setHours(7, 0, 0, 0);
  return Math.round((at - Date.now()) / 1000);
}

const THEMES = ["system", "light", "dark"];
/**
 * The header's theme and language buttons, in `[data-prefs]` (`theme`: the
 * theme only, for the docs, whose language is their address's). The theme is
 * set before the page paints by /ui/theme.js; this only changes it.
 */
function prefs() {
  const slot = document.querySelector("[data-prefs]");
  if (!slot) return;
  const themeOnly = slot.dataset.prefs === "theme";
  const lang = document.createElement("button");
  lang.type = "button";
  lang.className = "small";
  lang.textContent = C.lang_other;
  lang.title = C.lang_title;
  lang.addEventListener("click", () => { store.set("monitor.lang", LANG === "pt" ? "en" : "pt"); location.reload(); });
  const theme = document.createElement("button");
  theme.type = "button";
  theme.className = "small";
  const show = () => {
    const now = store.get("monitor.theme") || "system";
    theme.textContent = C["theme_" + now];
    theme.title = fmt(C.theme_title, C["theme_" + now].replace(/^\S+\s/, ""));
  };
  theme.addEventListener("click", () => {
    const now = store.get("monitor.theme") || "system";
    const next = THEMES[(THEMES.indexOf(now) + 1) % THEMES.length];
    store.set("monitor.theme", next === "system" ? null : next);
    if (next === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = next;
    show();
  });
  show();
  slot.append(...(themeOnly ? [theme] : [theme, lang]));
}
prefs();

/** Fills `data-t` elements with the page's texts. */
export function fill(T, root = document) {
  for (const el of root.querySelectorAll("[data-t]")) el.textContent = T[el.dataset.t] ?? el.dataset.t;
}
