// A file an AI agent was asked for (0.4.6): downloaded once, by the button,
// so that a chat app that opens the link for a preview does not use it up.
import { $, bytes, fill, texts } from "/ui/core.js";

const T = texts("file");
fill(T);
const say = (text, tone = "bad") => { $("flash").hidden = !text; $("flash").textContent = text; $("flash").className = `flash ${tone}`; };

$("get").addEventListener("click", async () => {
  say(T.getting, "ok");
  $("get").disabled = true;
  let got = false;
  try {
    const r = await fetch(location.pathname, { method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: "{}" });
    got = r.ok;
    if (r.ok) {
      const name = decodeURIComponent((r.headers.get("content-disposition") || "").split("UTF-8''")[1] || "file");
      const file = await r.blob();
      $("before").hidden = true;
      $("after").hidden = false;
      $("name").textContent = name;
      $("size").textContent = bytes(file.size);
      // Kept by this page while it is open: the link does not work again.
      $("save").href = URL.createObjectURL(file);
      $("save").download = name;
      $("save").click();
      say("");
    } else if (r.status === 410) {
      $("before").hidden = true;
      say(T.gone);
    } else {
      const d = await r.json().catch(() => ({}));
      say([T.wrong, d.hint].filter(Boolean).join(" "));
    }
  } catch {
    // Cut in the middle: it was used up. Not reached: it was not.
    $("before").hidden = got;
    say(got ? T.cut : T.wrong);
  }
  $("get").disabled = false;
});
