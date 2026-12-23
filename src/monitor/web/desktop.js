// A Windows server's desktop (0.3.12): noVNC's core, drawn in this page, to
// the panel's WebSocket of the same screen. On the screens' name, never the
// panel's. Watching, the panel itself drops the mouse and the keyboard;
// `viewOnly` here is only the page's own word.
import { $, fill, fmt, openDialog, texts } from "/ui/core.js";
import RFB from "./novnc/core/rfb.js";
import KeyTable from "./novnc/core/input/keysym.js";
import keysyms from "./novnc/core/input/keysymdef.js";

const T = texts("desktop");
fill(T);
const query = new URLSearchParams(location.search);
const name = query.get("name") || "";
const watching = query.get("view_only") === "1";
$("name").textContent = name;
document.title = `${name} · ${T.desktop}`;

let rfb = null;
let remoteText = "";
let asked = false;
const say = (text, tone = "muted") => { $("state").textContent = text; $("state").className = `small ${tone}`; };

function connect() {
  asked = false;
  $("over").hidden = true;
  $("end").hidden = false;
  say(T.connecting);
  const url = new URL("websockify", location.href);
  url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
  url.search = "";
  rfb = new RFB($("desk"), url.href, { shared: true });
  rfb.viewOnly = watching;
  rfb.scaleViewport = true;
  rfb.background = "transparent";
  rfb.addEventListener("connect", () => {
    say(watching ? T.watching : T.controlling, watching ? "muted" : "warn");
    $("text").hidden = $("cad").hidden = watching;
    rfb.focus();
  });
  rfb.addEventListener("clipboard", (e) => { remoteText = e.detail.text; });
  rfb.addEventListener("disconnect", () => {
    rfb = null;
    $("text").hidden = $("cad").hidden = $("end").hidden = true;
    if ($("text-dialog").open) $("text-dialog").close();
    say(T.closed);
    $("why").textContent = asked ? T.closed_you : T.closed_why;
    $("over").hidden = false;
    $("again").focus();
  });
}

$("again").addEventListener("click", connect);
$("end").addEventListener("click", () => { asked = true; rfb?.disconnect(); });
$("cad").addEventListener("click", () => { rfb?.sendCtrlAltDel(); rfb?.focus(); });
$("full").addEventListener("click", () => {
  if (document.fullscreenElement) document.exitFullscreen();
  else document.documentElement.requestFullscreen?.();
  rfb?.focus();
});

// Text to the machine: in its clipboard, or typed key by key, which works
// where nothing pastes (a sign-in screen) and from a phone.
$("text").addEventListener("click", () => { $("text-value").value = remoteText; openDialog($("text-dialog")); $("text-value").select(); });
$("text-dialog").addEventListener("close", () => { $("text-value").value = ""; rfb?.focus(); });
$("text-put").addEventListener("click", () => {
  rfb?.clipboardPasteFrom($("text-value").value);
  $("text-dialog").close();
});
$("text-type").addEventListener("click", () => {
  const text = $("text-value").value.replaceAll("\r\n", "\n");
  $("text-dialog").close();
  for (const c of text) {
    const key = c === "\n" ? KeyTable.XK_Return : c === "\t" ? KeyTable.XK_Tab : keysyms.lookup(c.codePointAt(0));
    rfb?.sendKey(key, null);
  }
});

if (watching) $("name").title = fmt(T.watch_title, name);
connect();
