// A file sent to a client (1.2.0): the button asks for this download's own
// address and the browser takes it from there, whatever the file's size.
import { $, fill, fmt, texts } from "/ui/core.js";

const T = texts("download");
fill(T);
const say = (text, tone = "bad") => { $("flash").hidden = !text; $("flash").textContent = text; $("flash").className = `flash ${tone}`; };
const { left, until } = $("link").dataset;
$("left").textContent = fmt(T.left, left, new Date(until * 1000).toLocaleString(document.documentElement.lang || undefined, { dateStyle: "short", timeStyle: "short" }));

$("get").addEventListener("click", async () => {
  $("get").disabled = true;
  try {
    const r = await fetch(location.pathname, { method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: "{}" });
    const d = await r.json().catch(() => ({}));
    if (r.ok && d.to) {
      say(fmt(T.getting, d.name), "ok");
      location.assign(d.to);
    } else say(r.status === 410 ? T.over : T.wrong);
  } catch { say(T.wrong); }
  // Pressed twice by habit: not two downloads.
  setTimeout(() => { $("get").disabled = false; }, 5000);
});
