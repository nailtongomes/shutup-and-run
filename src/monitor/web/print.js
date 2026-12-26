// A screenshot an AI agent asked for (0.4.5): shown once, by the button, so
// that a chat app that opens the link for a preview does not use it up.
import { $, fill, request, texts, when } from "/ui/core.js";

const T = texts("print");
fill(T);
const say = (text) => { $("flash").hidden = !text; $("flash").textContent = text; };

$("show").addEventListener("click", async () => {
  say("");
  $("show").disabled = true;
  const r = await request(location.pathname, { body: {} });
  $("show").disabled = false;
  if (!r.ok) {
    say(r.status === 410 ? T.gone : T.wrong);
    $("before").hidden = r.status === 410;
    return;
  }
  const d = r.data;
  $("before").hidden = true;
  $("after").hidden = false;
  $("what").textContent = [d.server, d.job].filter(Boolean).join(" · ");
  $("taken").textContent = when(d.taken_at);
  $("picture").alt = T.alt;
  $("picture").src = $("save").href = "data:image/png;base64," + d.png;
  $("save").download = `print-${new Date(d.taken_at * 1000).toISOString().slice(0, 19).replace(/\D/g, "")}.png`;
});
