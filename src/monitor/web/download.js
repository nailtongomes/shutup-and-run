// A file sent to a client (1.2.0): the button asks for this download's own
// address and the browser takes it from there, whatever the file's size.
import { $, fill, fmt, texts } from "/ui/core.js";

const T = texts("download");
fill(T);
const say = (text, tone = "bad") => { $("flash").hidden = !text; $("flash").textContent = text; $("flash").className = `flash ${tone}`; };
const { left, until, locked } = $("link").dataset;
$("left").textContent = fmt(T.left, left, new Date(until * 1000).toLocaleString(document.documentElement.lang || undefined, { dateStyle: "short", timeStyle: "short" }));
$("lock").hidden = locked !== "true";
$("password").required = locked === "true";

$("form").addEventListener("submit", async (event) => {
  event.preventDefault();
  $("get").disabled = true;
  let again = 0;
  try {
    const r = await fetch(location.pathname, { method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: JSON.stringify(locked === "true" ? { password: $("password").value } : {}) });
    const d = await r.json().catch(() => ({}));
    if (r.ok && d.to) {
      say(fmt(T.getting, d.name), "ok");
      location.assign(d.to);
      // Pressed twice by habit: not two downloads.
      again = 5000;
    } else if (d.code === "wrong_password" || d.code === "password") { say(T.wrong_password); $("password").select(); }
    else say(r.status === 410 ? T.over : d.code === "wait" ? T.wait : T.wrong);
  } catch { say(T.wrong); }
  setTimeout(() => { $("get").disabled = false; }, again);
});
