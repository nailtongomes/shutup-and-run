// shutup-and-run monitor: the page. It talks only to this process
// (/api/...), which talks to the servers. No library, nothing from outside.
//
// This file starts it: its texts, and the reading every 5 seconds. Each part
// is a file in page/, with what it does in its first line; what they share is
// in page/state.js.
import "/page/desktop.js";
import "/page/server.js";
import "/page/repeats.js";
import "/page/repeat_edit.js";
import "/page/push.js";
import "/page/burst.js";
import "/page/actions.js";
import "/page/snapshot.js";
import "/page/scripts.js";
import "/page/files.js";
import "/page/permits.js";
import "/page/log.js";
import "/page/relays.js";
import "/page/tasks.js";
import "/page/admin.js";
import { $, every, LANG } from "/ui/core.js";
import { T } from "/page/state.js";
import { paintNotify } from "/page/notices.js";
import { refresh } from "/page/fleet.js";
import { endedPrefs } from "/page/ended.js";

// ---- start

$("add").textContent = T.add;
$("export").textContent = T.export;
document.querySelector("#import-label span").textContent = T.import;
$("docs-link").textContent = T.docs;
$("docs-link").href = "/docs?lang=" + LANG;
if ($("web-link")) $("web-link").textContent = T.web_link;
if ($("beats-link")) $("beats-link").textContent = T.beats_link;
if ($("apps-link")) $("apps-link").textContent = T.apps_link;
if ($("share-link")) $("share-link").textContent = T.share_link;
$("secrets-link").textContent = T.secrets_link;

$("read-fp").textContent = T.read_fp;
$("form-save").textContent = T.save;
$("form-cancel").textContent = T.cancel;
$("local-load").textContent = T.local_load;
$("push-docs").textContent = T.push_docs;
$("push-docs").href = "/docs?lang=" + LANG + "#push";
$("relays-docs").href = "/docs?lang=" + LANG + "#relays";
$("push-request").value = "{}";
for (const [id, key] of [["push-check", "check"], ["push-repeat", "push_repeat"], ["push-cron", "push_cron"], ["log-first-error", "log_first_error"], ["restore-open", "restore_open"], ["restore-go", "restore_go"], ["restore-cancel", "cancel"], ["snap-save", "export"], ["snap-cancel", "cancel"], ["ended-csv", "csv_ended"], ["tpl-load", "tpl_load"], ["tpl-save", "tpl_save"], ["tpl-delete", "tpl_delete"], ["copy-curl", "copy_curl"], ["copy-n8n", "copy_n8n"], ["image-pull", "image_pull"], ["image-check", "image_check"], ["kv-save", "kv_save"], ["relay-add", "relay_add"], ["relays-docs", "relays_docs"], ["relay-save", "save"], ["relay-cancel", "cancel"], ["invite-go", "i_make"], ["invite-copy", "i_copy"], ["invite-message", "i_message"], ["invite-close", "cancel"], ["ns-go", "ns_make"], ["ns-copy", "i_copy"], ["ns-close", "cancel"], ["env-copy", "env_copy"], ["env-use", "env_use"], ["env-real-env", "env_real_env"], ["env-real-json", "env_real_json"], ["log-screen", "take_control"], ["log-refresh", "log_refresh"], ["log-copy", "log_copy"], ["log-ai", "log_ai"], ["log-download", "log_download"], ["log-close", "log_close"], ["scripts-close", "log_close"]]) $(id).textContent = T[key];
$("ended-search").placeholder = T.f_search;
$("scripts-search").placeholder = T.scripts_search;
$("scripts-search").setAttribute("aria-label", T.scripts_search);
$("scripts-own-line").setAttribute("aria-label", T.scripts_own_line);
$("log-filter").placeholder = T.log_filter;
$("ended-failed").checked = endedPrefs.failed;
$("ended-short").checked = endedPrefs.short;
$("ended-short").parentElement.title = T.f_short_title;
$("ended-limit").value = String(endedPrefs.limit);
paintNotify();
document.querySelectorAll("[data-t]").forEach((el) => { el.textContent = T[el.dataset.t]; });
document.addEventListener("click", (event) => {
  const menu = $("more-menu");
  if (menu.open && (!menu.contains(event.target) || event.target.closest(".menu-list > :is(button, a)"))) menu.open = false;
});
$("more-menu").addEventListener("keydown", (event) => {
  if (event.key !== "Escape" || !event.currentTarget.open) return;
  event.currentTarget.open = false;
  event.currentTarget.querySelector("summary").focus();
});
every(refresh, 5);
