// A link by which someone sends files to the owner (1.9.0): nothing of the
// owner's is said here, nor what was sent before.
import { $, bytes, fill, fmt, putFile, texts } from "/ui/core.js";

const T = texts("upload");
fill(T);
const say = (text, tone = "bad") => { $("flash").hidden = !text; $("flash").textContent = text; $("flash").className = `flash ${tone}`; };
const { until, locked, most } = $("link").dataset;
let left = Number($("link").dataset.left);
const shown = () => { $("left").textContent = fmt(T.left, left, bytes(Number(most)), new Date(until * 1000).toLocaleString(document.documentElement.lang || undefined, { dateStyle: "short", timeStyle: "short" })); };
shown();
$("lock").hidden = locked !== "true";
$("password").required = locked === "true";

const WHY = { AGENT_NOT_NOW: "over", FILES_FULL: "full", FILES_TOO_LARGE: "large", AGENT_ARGUMENTS: "name", wrong_password: "wrong_password", password: "wrong_password", wait: "wait" };
$("form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const file = $("file").files[0];
  if (!file) return;
  if (file.size > Number(most)) return say(fmt(T.large, bytes(Number(most))));
  $("send").disabled = true;
  const headers = locked === "true" ? { "x-password": encodeURIComponent($("password").value) } : {};
  const r = await putFile("PUT", `${location.pathname}?${new URLSearchParams({ name: file.name })}`, file, headers, (part) => say(fmt(T.sending, file.name, part), "ok"));
  $("send").disabled = false;
  if (!r.ok) return say(r.data?.code === "FILES_TOO_LARGE" ? fmt(T.large, bytes(Number(most))) : T[WHY[r.data?.code]] || T.wrong);
  left = r.data.left;
  say(fmt(T.sent, file.name), "ok");
  $("file").value = "";
  if (left > 0) shown(); else { $("form").hidden = true; $("left").textContent = T.done; }
});
