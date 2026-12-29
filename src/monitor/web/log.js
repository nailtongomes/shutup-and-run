// A job's log an AI agent was asked for (0.4.11): shown by the button, so
// that a chat app that opens the link for a preview does not use it up. Of a
// job that runs, it follows what is printed until the end.
import { $, fill, fmt, request, texts, when } from "/ui/core.js";

const T = texts("log");
fill(T);
const EVERY = 3000;
const say = (text) => { $("flash").hidden = !text; $("flash").textContent = text; };
let last = null;

function draw(d) {
  const box = $("text"), atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 30;
  $("before").hidden = true;
  $("after").hidden = false;
  $("what").textContent = [d.server, d.job].filter(Boolean).join(" · ");
  $("state").textContent = d.running ? T.running
    : d.reason === "exited" && d.exit_code === 0 ? fmt(T.ended_ok, when(d.ended_at))
      : fmt(T.ended_bad, when(d.ended_at), [d.reason, d.exit_code].filter((v) => v !== null && v !== undefined).join(" "));
  if (box.textContent !== (d.text || T.empty)) box.textContent = d.text || T.empty;
  if (!last || atEnd) box.scrollTop = box.scrollHeight;
  $("note").textContent = d.running ? T.follows : [d.whole ? "" : T.last_lines, T.once].filter(Boolean).join(" ");
  last = d;
}

async function read() {
  const r = await request(location.pathname, { body: {} });
  if (r.ok) {
    say("");
    draw(r.data);
    if (r.data.running) setTimeout(read, EVERY);
    return;
  }
  say(r.status === 410 ? T.gone : last ? T.again : T.wrong);
  if (r.status === 410) $("before").hidden = true;
  // The page already follows it: a server that restarts comes back.
  else if (last) setTimeout(read, EVERY * 3);
}

$("show").addEventListener("click", async () => {
  say("");
  $("show").disabled = true;
  await read();
  $("show").disabled = false;
});
$("save").addEventListener("click", () => {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([last.text], { type: "text/plain" }));
  link.download = `${(last.job || "log").replace(/[^\w.-]+/g, "_").slice(0, 80)}.log`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 10000);
});
