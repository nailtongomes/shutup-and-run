// A server's maintenance: its actions, and its capacity.
import { readSize } from "/ui/repeat-env.js";
import { $, ask, bytes, esc, fmt, LANG, when } from "/ui/core.js";
import { adminBusy, atLeast, call, onWindows, renderedAdmin, selected, serverName, setAdminBusy, setRenderedAdmin,
  stale, state, T } from "/page/state.js";
import { sizeSaid } from "/page/repeat_edit.js";
import { refresh } from "/page/fleet.js";

export function renderServerAdmin(server) {
  const health = server?.health;
  const supported = health?.machine?.profile === "server";
  $("server-admin-card").hidden = !supported;
  if (renderedAdmin !== server?.binding) {
    setRenderedAdmin(server?.binding);
    $("server-admin-result").replaceChildren();
  }
  // A Windows server's temporary folders (0.3.14): the cleanup goes on with
  // them after it answered, and the server's own reading says how it went.
  const pass = health?.machine?.maintenance?.last_attempt;
  $("server-admin-temp").hidden = !pass?.temp;
  $("server-admin-temp").textContent = pass?.temp ? [T.temp, when(pass.at), tempText(pass.temp)].join(" · ") : "";
  if (!supported) return;
  const excess = Math.max(0, health.slots_used - health.slots_total);
  $("server-admin-summary").textContent = [
    `${health.slots_used}/${health.slots_total} ${T.slots.toLowerCase()}`,
    excess ? fmt(T.admin_excess, excess) : "",
    stale(server) ? T.stale_data : "",
  ].filter(Boolean).join(" · ");
  for (const id of ["admin-capacity", "admin-checks"]) {
    $(id).disabled = adminBusy || !health.capacity_admin || server.stopped;
  }
  $("admin-cleanup").disabled = adminBusy || server.stopped;
}

const tempText = (temp) =>
  temp.status === "running" ? T.temp_running :
  temp.status === "interrupted" ? T.temp_interrupted :
  fmt(T.temp_done, bytes(temp.freed_bytes), temp.removed, temp.in_use);

export const adminCall = (server, command) =>
  call("/api/server-admin", { name: server.name, binding: server.binding, command });

// ---- capacity (0.4.9): what each task used, what is set, what would fit

export const GIB = 1024 ** 3;
const inGib = (n) => (n / GIB).toLocaleString(LANG === "pt" ? "pt-BR" : "en-US", { maximumFractionDigits: 2, useGrouping: false });
/** The three values an edit is made of; a server before 0.4.9 has the first. */
const capacityNow = (c) => ({ slots: c.effective_max_slots, job: c.max_job_memory_bytes, free: c.min_free_memory_bytes });

/** How many fit at once, as `capacity::fit` in the server says it. */
function capacityFit(want, answer) {
  const each = answer.tasks.map((t) => t.named_bytes ?? Math.min(want.job, t.wanted_bytes ?? want.job));
  if (!each.length) each.push(want.job);
  const quota = Math.max(0, answer.capacity.memory_total_bytes - want.free);
  const [least, most] = [Math.max(...each), Math.min(...each)].map((one) => Math.min(want.slots, Math.floor(quota / Math.max(1, one))));
  return least === most ? String(most) : fmt(T.capacity_range, least, most);
}

/** What changed, one line each. */
function capacityChanges(from, to) {
  return [
    from.slots !== to.slots && `${T.capacity_slots}: ${from.slots} → ${to.slots}`,
    to.job != null && from.job !== to.job && `${T.per_job}: ${bytes(from.job)} → ${bytes(to.job)}`,
    to.free != null && from.free !== to.free && `${T.capacity_free}: ${bytes(from.free)} → ${bytes(to.free)}`,
  ].filter(Boolean);
}
const changeBefore = (c) => ({ slots: c.previous, job: c.previous_max_job_memory_bytes, free: c.previous_min_free_memory_bytes });
const changeAfter = (c) => ({ slots: c.max_slots, job: c.max_job_memory_bytes, free: c.min_free_memory_bytes });

function capacityTasks(server, answer) {
  if (!answer.tasks.length) return `<p class="small muted">${esc(T.capacity_no_tasks)}</p>`;
  const rows = answer.tasks.map((t) => {
    const repeat = t.repeat_id && server.repeats?.repeats?.find((r) => r.id === t.repeat_id);
    const image = t.image.split("/").pop();
    const name = repeat?.label || repeat?.job_key || t.label || image;
    const why = t.named_bytes != null ? "" : t.oom_killed ? fmt(T.capacity_oom, t.oom_killed) : t.measured < 3 ? T.capacity_few : "";
    const kept = t.named_bytes != null ? fmt(T.capacity_named, bytes(t.reserved_bytes))
      : t.reserved_bytes === answer.capacity.max_job_memory_bytes ? fmt(T.capacity_limit, bytes(t.reserved_bytes)) : bytes(t.reserved_bytes);
    return `<tr><td><div>${esc(name)}${name === image ? "" : ` <span class="muted small">${esc(image)}</span>`}</div></td><td data-label="${esc(T.capacity_measured)}">${esc(t.measured)}</td>
      <td data-label="${esc(T.capacity_peak)}">${esc(bytes(t.memory_peak_bytes))}</td><td data-label="${esc(T.capacity_kept)}"><div>${esc(kept)}${why ? ` <span class="small ${t.oom_killed ? "bad" : "muted"}">${esc(why)}</span>` : ""}</div></td></tr>`;
  });
  const table = (list) => `<div class="table-wrap"><table class="cards capacity-tasks"><thead><tr>${[T.capacity_task, T.capacity_measured, T.capacity_peak, T.capacity_kept].map((h) => `<th>${esc(h)}</th>`).join("")}</tr></thead><tbody>${list.join("")}</tbody></table></div>`;
  return table(rows.slice(0, 8)) + (rows.length > 8 ? `<details><summary>${esc(fmt(T.capacity_more_tasks, rows.length - 8))}</summary>${table(rows.slice(8))}</details>` : "")
    + (onWindows(server) ? "" : `<p class="small muted">${esc(T.capacity_tasks_lead)}</p>`);
}

function capacityView(server, answer, changes, message) {
  const c = answer.capacity;
  const now = capacityNow(c);
  const memory = c.memory_total_bytes != null && c.max_job_memory_bytes != null;
  const said = memory ? answer.suggestion : null;
  const week = answer.worker?.week;
  const own = server.health?.own_use?.service;
  const from = (value, config, text = String) => value === config ? T.capacity_from_config : fmt(T.capacity_from_panel, text(config));
  const fields = [
    { key: "slots", label: T.capacity_slots, value: String(now.slots), said: said && String(said.max_slots), from: from(now.slots, c.configured_max_slots) },
    memory && { key: "job", label: T.capacity_job, value: inGib(now.job), unit: " GiB", said: said && inGib(said.max_job_memory_bytes), from: from(now.job, c.configured_max_job_memory_bytes, bytes) },
    memory && { key: "free", label: T.capacity_free, value: inGib(now.free), unit: " GiB", said: said && inGib(said.min_free_memory_bytes), from: from(now.free, c.configured_min_free_memory_bytes, bytes),
      note: now.free === c.default_min_free_memory_bytes ? "" : fmt(T.capacity_default, bytes(c.default_min_free_memory_bytes)) },
  ].filter(Boolean);
  const box = document.createElement("div");
  box.id = "capacity-view";
  box.innerHTML = `<h3>${esc(T.capacity)}${memory ? ` <span class="muted small">${esc(fmt(T.capacity_of, bytes(c.memory_total_bytes), fmt(T.cpus, answer.checks.cpus ?? "–")))}</span>` : ""}</h3>
    ${message ? `<p class="small ok" id="capacity-note">${esc(message)}</p>` : ""}
    ${week ? `<p class="small">${esc(fmt(T.capacity_week, week.slots_peak ?? "–", now.slots, week.memory_refusals, week.oom_killed, bytes(week.memory_min_bytes)))}</p>` : ""}
    ${own?.memory_peak_bytes ? `<p class="small" id="capacity-own">${esc(fmt(T.capacity_own, bytes(own.memory_bytes), bytes(own.memory_peak_bytes)))}</p>` : ""}
    ${memory ? capacityTasks(server, answer) : `<p class="small muted">${esc(T.capacity_old)}</p>`}
    <form id="capacity-form"><fieldset ${c.local_max_slots ? "" : "disabled"}>
      <table class="capacity-fields"><thead><tr><th>${esc(T.capacity_setting)}</th><th>${esc(T.capacity_now)}</th>${said ? `<th>${esc(T.capacity_suggested)}</th>` : ""}<th>${esc(T.capacity_from)}</th></tr></thead><tbody>
      ${fields.map((f) => `<tr><td><label for="capacity-${f.key}">${esc(f.label)}</label></td>
        <td><input id="capacity-${f.key}" ${f.key === "slots" ? 'inputmode="numeric"' : `placeholder="${esc(T.size_example)}"`} value="${esc(f.value)}" size="8" autocomplete="off" required>${f.key === "slots" ? "" : `<div class="small muted" id="capacity-${f.key}-is"></div>`}</td>
        ${said ? `<td data-label="${esc(T.capacity_suggested)}">${f.said === f.value ? esc(f.said + (f.unit || "")) : `<b>${esc(f.said + (f.unit || ""))}</b>`}</td>` : ""}
        <td class="small muted" data-label="${esc(T.capacity_from)}">${esc(f.from)}${f.note ? `<br>${esc(f.note)}` : ""}</td></tr>`).join("")}
      </tbody></table>
      ${memory ? `<p id="capacity-fit"><b></b></p>
      <p class="small" id="capacity-why">${esc(!said ? T.capacity_wait : said.reasons.length ? said.reasons.map((r) => T.capacity_reasons[r] || r).join(" ") : T.capacity_fine)}</p>` : ""}
      <div class="row">${said?.reasons.length ? `<button type="button" class="primary" id="capacity-apply">${esc(T.capacity_apply)}</button>` : ""}
        <button type="submit" ${said?.reasons.length ? "" : 'class="primary"'}>${esc(T.capacity_save)}</button>
        ${changes[0]?.revision === c.revision ? `<button type="button" id="capacity-undo">${esc(T.capacity_undo)}</button>` : ""}</div>
    </fieldset></form>
    ${c.local_max_slots ? "" : `<p class="small warn">${esc(T.capacity_off)}</p>`}
    <p class="small bad" id="capacity-error" role="alert"></p>
    ${changes.length ? `<details id="capacity-history"><summary>${esc(T.capacity_history)}</summary><ul>${changes.map((one) => `<li>${esc([when(one.at), ...capacityChanges(changeBefore(one), changeAfter(one))].join(" · "))}</li>`).join("")}</ul></details>` : ""}`;
  // A field left as it came keeps its exact bytes: the page shows two digits.
  const read = () => Object.fromEntries(fields.map((f) => {
    const text = box.querySelector(`#capacity-${f.key}`).value.trim();
    if (text === f.value) return [f.key, now[f.key]];
    if (f.key === "slots") return [f.key, /^\d{1,3}$/.test(text) ? Number(text) : NaN];
    const size = readSize(text);
    return [f.key, size ? Math.round(size.bytes / 1024 ** 2) * 1024 ** 2 : NaN];
  }));
  const paint = () => {
    box.querySelector("#capacity-error").textContent = "";
    if (!memory) return;
    const want = read();
    for (const key of ["job", "free"]) {
      const at = box.querySelector(`#capacity-${key}-is`);
      at.textContent = Number.isNaN(want[key]) ? T.size_bad : sizeSaid(want[key]);
      at.classList.toggle("bad", Number.isNaN(want[key]));
    }
    box.querySelector("#capacity-fit b").textContent = fmt(T.capacity_fit, Object.values(want).some(Number.isNaN) ? "–" : capacityFit(want, answer));
  };
  paint();
  box.querySelector("form").addEventListener("input", paint);
  box.querySelector("form").addEventListener("submit", (event) => { event.preventDefault(); runServerAdmin("save", { answer, want: read() }); });
  box.querySelector("#capacity-apply")?.addEventListener("click", () =>
    runServerAdmin("save", { answer, want: { slots: said.max_slots, job: said.max_job_memory_bytes, free: said.min_free_memory_bytes } }));
  box.querySelector("#capacity-undo")?.addEventListener("click", () => {
    const old = changeBefore(changes[0]);
    runServerAdmin("save", { answer, want: memory ? { slots: old.slots, job: old.job ?? now.job, free: old.free ?? now.free } : { slots: old.slots } });
  });
  return box;
}

/** Why these values cannot be: said before anything is sent. */
function capacityWrong(want, c) {
  if (!(want.slots >= 1 && want.slots <= c.local_max_slots)) return fmt(T.capacity_bad_slots, c.local_max_slots);
  const now = capacityNow(c);
  if (Number.isNaN(want.job) || Number.isNaN(want.free)) return T.size_bad;
  if (want.job === undefined || (want.job === now.job && want.free === now.free)) return "";
  const fits = (want.job === now.job || want.job >= c.least_job_memory_bytes) && (want.free === now.free || want.free >= c.least_free_memory_bytes)
    && want.job + want.free <= c.memory_total_bytes;
  return fits ? "" : fmt(T.capacity_bad_memory, bytes(c.least_job_memory_bytes), bytes(c.least_free_memory_bytes), bytes(c.memory_total_bytes));
}

export async function runServerAdmin(action, edit) {
  const server = state?.servers.find((entry) => entry.name === selected);
  if (!server?.binding || adminBusy || server.stopped) return;
  const visible = () => selected === server.name && renderedAdmin === server.binding;
  const show = (message) => {
    if (visible()) $("server-admin-result").textContent = message;
  };
  setAdminBusy(true);
  renderServerAdmin(server);
  try {
    if (action === "cleanup") {
      const days = server.health?.machine?.maintenance?.temp_days;
      const text = fmt(atLeast(server.health?.version, "1.0.0") ? T.clean_beside : server.health?.machine?.maintenance ? T.worker_clean : T.admin_cleanup_confirm, serverName(server));
      if (!await ask({text, details: days ? fmt(T.temp_confirm, days) : undefined, ok:T.cleanup, danger:true}) || !visible()) return;
      const result = await adminCall(server, {action});
      const answer = result.data.answer;
      if (result.ok && answer?.errors) show(T.worker_partial);
      else if (result.ok) show([fmt(T.admin_cleanup_done, bytes(answer?.freed_bytes)), answer?.temp ? T.temp_started : ""].filter(Boolean).join(" "));
      else if (answer?.code === "JOBS_RUNNING") show(T.admin_cleanup_busy);
      else if (result.status === 0 || (result.data.status || result.status) >= 500) show(T.admin_unknown);
      else show(T.admin_unavailable);
      refresh();
      return;
    }
    const capacityAgain = async (message) => {
      const [current, past] = await Promise.all([adminCall(server, {action:"checks"}), adminCall(server, {action:"history"})]);
      if (!visible()) return;
      const answer = current.data.answer;
      if (!current.ok || !answer?.capacity || !answer.checks) { show(message || T.admin_unavailable); return; }
      $("server-admin-result").replaceChildren(capacityView(server, { ...answer, tasks: answer.tasks || [] }, past.ok ? past.data.answer?.changes || [] : [], message));
    };
    if (action === "capacity") { await capacityAgain(); return; }
    if (action === "save") {
      const { answer, want } = edit;
      const c = answer.capacity;
      const wrong = (text) => { const at = $("capacity-error"); if (visible() && at) at.textContent = text; };
      wrong("");
      const bad = capacityWrong(want, c);
      if (bad) { wrong(bad); return; }
      const changes = capacityChanges(capacityNow(c), want);
      if (!changes.length) { wrong(T.capacity_same); return; }
      if (want.job !== undefined) changes.push(fmt(T.capacity_fit, capacityFit(want, answer)));
      if (!await ask({text:fmt(T.capacity_confirm, serverName(server)), details:changes.join("\n"), ok:T.capacity_save}) || !visible()) return;
      const operation_id = Array.from(crypto.getRandomValues(new Uint8Array(16)), n => n.toString(16).padStart(2, "0")).join("");
      const command = {action:"slots", max_slots:want.slots, revision:c.revision, operation_id};
      if (want.job !== undefined) Object.assign(command, {max_job_memory_bytes:want.job, min_free_memory_bytes:want.free});
      const result = await adminCall(server, command);
      const status = result.data.status || result.status;
      const code = result.data.answer?.code;
      let saved = result.ok && result.data.answer?.change?.operation_id === operation_id;
      if (!saved && ![400,401,403,404,409].includes(status)) {
        // The answer was lost, not the edit: ask for it, never send it again.
        const past = await adminCall(server, {action:"history", operation_id});
        saved = past.ok && !!past.data.answer?.changes?.some(change => change.operation_id === operation_id);
        if (!saved) { wrong(T.admin_unknown); return; }
      }
      if (saved) await capacityAgain(T.capacity_saved);
      else wrong(status === 409 ? T.admin_conflict : code === "CAPACITY_BELOW_REPEAT" ? T.capacity_below_repeat : code === "CAPACITY_BELOW_APPS" ? T.capacity_below_apps
        : code === "CAPACITY_MEMORY_INVALID" ? fmt(T.capacity_bad_memory, bytes(c.least_job_memory_bytes), bytes(c.least_free_memory_bytes), bytes(c.memory_total_bytes)) : T.admin_unavailable);
      refresh();
      return;
    }
    const current = await adminCall(server, {action:"checks"});
    const answer = current.data.answer;
    if (!current.ok || !answer?.capacity || !answer.checks || !answer.recommendation || !visible()) { show(T.admin_unavailable); return; }
    const capacity = answer.capacity;
    const ceiling = capacity.local_max_slots;
    {
      const report = answer.checks;
      const advice = answer.recommendation;
      const worker = answer.worker;
      const week = worker?.week;
      const status = value => T.worker_status.split("|")[["healthy","warning","critical","insufficient_data","success","partial","failed","interrupted","running","never"].indexOf(value)] || "–";
      const details = [
        onWindows(server) ? "" : `${T.admin_docker} · ${report.docker_available ? T.admin_docker_ok : T.admin_docker_down}`,
        `${T.memory} · ${bytes(report.memory_available_bytes)}`,
        `${T.disk} · ${bytes(report.disk_free_bytes)}`,
        onWindows(server) && report.load1 == null ? "" : `${T.load} · ${report.load1 ?? "–"} / ${report.cpus ?? "–"}`,
        ceiling ? fmt(T.admin_ceiling, ceiling) : "",
        ...(week ? [
          [status(worker.status), ...(worker.findings || [])].join(" · "),
          fmt(T.worker_week, week.coverage_percent, week.slots_peak ?? "–", week.no_slots),
          fmt(T.worker_jobs, week.completed, week.application_failures, week.oom_killed, week.timeouts),
          fmt(T.worker_storage, bytes(worker.storage?.logs_bytes), bytes(worker.storage?.database_bytes), worker.storage?.days_to_minimum ?? "–"),
          week.suggested_max_slots ? fmt(T.worker_more, week.suggested_max_slots) :
            week.decision === "REVIEW_CAPACITY" ? T.worker_review : week.decision === "KEEP_CURRENT" ? T.worker_keep : T.worker_wait,
        ] : [advice.suggested_max_slots ? fmt(T.admin_suggested, advice.suggested_max_slots, advice.sample_size) : fmt(T.admin_no_suggestion, advice.sample_size)]),
      ].filter(Boolean);
      const list = document.createElement("ul");
      for (const text of details) {
        const entry = document.createElement("li");
        entry.textContent = text;
        list.append(entry);
      }
      $("server-admin-result").replaceChildren(list);
      if (worker?.maintenance) {
        const history = document.createElement("details");
        const title = document.createElement("summary");
        const last = worker.maintenance.last_success;
        title.textContent = fmt(T.worker_history, last ? when(last) : "–");
        history.append(title);
        for (const pass of worker.history || []) {
          const row = document.createElement("p");
          row.textContent = [when(pass.at), status(pass.status), fmt(T.worker_pass, pass.containers, pass.images, pass.logs, pass.errors),
            pass.untagged ? fmt(T.pass_untagged, pass.untagged) : "", pass.robot_files ? fmt(T.pass_robot_files, pass.robot_files) : "", bytes(pass.freed_bytes), pass.trigger === "low_disk" ? T.pass_low_disk : "", pass.temp ? `${T.temp}: ${tempText(pass.temp)}` : ""].filter(Boolean).join(" · ");
          history.append(row);
        }
        $("server-admin-result").append(history);
      }
      // The logs of other containers it cut (1.0.0).
      if (worker?.cuts?.length) {
        const cuts = document.createElement("details");
        const heading = document.createElement("summary");
        heading.textContent = fmt(T.cuts_title, when(worker.cuts[0].at));
        cuts.append(heading);
        for (const cut of worker.cuts) {
          const row = document.createElement("p");
          row.textContent = [when(cut.at), fmt(T.cut_line, cut.container, bytes(cut.before_bytes), bytes(cut.freed_bytes)), cut.kept ? T.cut_kept : ""].filter(Boolean).join(" · ");
          cuts.append(row);
        }
        $("server-admin-result").append(cuts);
      }
      return;
    }
  } finally {
    setAdminBusy(false);
    renderServerAdmin(state?.servers.find((entry) => entry.name === selected));
  }
}

for (const action of ["capacity", "checks", "cleanup"]) {
  $(`admin-${action}`).addEventListener("click", () => runServerAdmin(action));
}
