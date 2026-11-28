// shutup-and-run monitor: the page. It talks only to this process
// (/api/...), which talks to the servers. No library, nothing from outside.
"use strict";

const store = {
  get(key) { try { return localStorage.getItem(key); } catch (_) { return null; } },
  set(key, value) { try { localStorage.setItem(key, value); } catch (_) { /* a private window */ } },
};
// The worker's `language` on this PC, until the person presses EN/PT.
const LANG = (store.get("monitor.lang") || document.documentElement.dataset.lang) === "pt" ? "pt" : "en";
const T = {
  en: {
    add: "+ Add server", export: "Export", import: "Import", docs: "Docs",
    add_title: "Add a server", edit_title: "Edit {}", save: "Save", cancel: "Cancel",
    f_name: "Name", f_url: "Address (https://IP:8787)", f_token: "Token (SHUTUP_AND_RUN_TOKEN of the server)",
    f_fp: "Certificate fingerprint (SHA-256)", read_fp: "Read from the server",
    fp_note: "then compare it with the one the install printed.",
    token_keep: "Leave it empty to keep the saved token.", token_new: "Saved on this PC only, in monitor.json (mode 600). Never shown again.",
    fp_read: "Read: {}. Compare it with what the server's install printed before saving.",
    none: "No server yet. Add one with its address, its token and its certificate's fingerprint.",
    first: "Reading…", slots: "Slots", free: "free: {}", state: "State", accepting: "Accepting",
    draining: "Paused (draining)", load: "Load (1 min)", cpus: "{} CPUs", memory: "Memory available",
    disk: "Disk free", min_total: "minimum {} · total {}", min: "minimum {}", cleanup: "Last cleanup",
    never: "never", cleaned: "{} images, {} freed", shortage: "Short of {}: {} free, {} needed. New jobs are refused until it clears.",
    chart_slots: "Slots used, last 30 min", chart_mem: "Memory available, last 30 min",
    used: "used", total: "total", available: "available", minimum: "minimum", ago_30: "-30 min", now: "now",
    jobs: "Running jobs", no_jobs: "No job running.", id: "id", job_key: "job_key", ckey: "concurrency_key",
    image: "image", phase: "phase", running_for: "running for", cpu: "CPU", mem_peak: "memory peak",
    cancel_job: "Cancel", confirm_cancel: "Cancel job {} ({}) on {}?\n\nIts container is stopped now; its callback says launcher_kill.",
    cancelled: "Job {} cancelled.", images: "Images prepared", no_images: "None since the service started. Prepare one with POST /v1/images/pull (see Docs).",
    prepare_failures: "Preparations that failed: {}", refusals: "Refused since the service started", no_refusals: "None.",
    ended: "Ended jobs in the history", averages: "Pulls: {} (average {} s) · starts: {} (average {} s)",
    server: "Server", url: "Address", fingerprint: "Fingerprint", checked: "Last read", ok_at: "Last answer",
    edit: "Edit", remove: "Remove", confirm_remove: "Remove {} from this monitor? Its token is deleted from this PC.",
    retry: "Try again", retry_warn: "Each wrong try counts toward the server's ban (auth_failures).",
    since: "since {}", data_from: "Showing what it answered at {}.", stopped: "Not reading this server until you change the token or try again.",
    footer: "Each server is read every {} s. Charts: 30 minutes, in this process's memory only. List: {}",
    local_down: "The monitor process does not answer. Is `shutup-and-run monitor` running?",
    export_warn: "The file carries the servers' tokens. Keep it like a password. Download it?",
    imported: "Imported: {} added, {} replaced.", bad_file: "That file is not a monitor export: {}",
    mode: "mode {}", profile: "profile {}", starting: "starting", running: "running", pull: "pull {}",
    push_title: "Push jobs to", push_intro: "The same request as POST /v1/jobs, sent count times, each once. Every {i} becomes 1, 2, 3…; a job_key with {i} makes sending the same burst again safe: what the server already took answers 200. Nothing is kept or retried: a refused job is listed with its reason.",
    push_request: "Request (JSON)", push_count: "Count", push_send: "Push", push_docs: "curl and Python",
    local_load: "From a task of this PC", local_pick: "choose a managed container…", local_none: "This PC has no managed container.",
    local_loaded: "Loaded {}. Its policy stays here; fill in: {}.", local_loaded_plain: "Loaded {}. Its policy stays here.",
    confirm_push: "Push {} job(s) to {}?", pushing: "Pushing…", bad_json: "The request is not JSON: {}",
    push_done: "Sent {} of {}: {} accepted (202), {} already there (200).", push_stopped: "Stopped at the first: every copy would get the same answer.",
    push_retry: "The refused ones may be pushed again in {} s; the same burst is safe.", answers: "Answers", accepted_jobs: "Accepted or already there",
    codes: {
      MONITOR_UNREACHABLE: "Server not answering", MONITOR_TOKEN_REJECTED: "Wrong token",
      MONITOR_BANNED: "This PC is banned on the server", MONITOR_CERT_CHANGED: "The certificate changed",
      MONITOR_SERVER_ERROR: "The server answered with an error",
    },
  },
  pt: {
    add: "+ Adicionar servidor", export: "Exportar", import: "Importar", docs: "Docs",
    add_title: "Adicionar servidor", edit_title: "Editar {}", save: "Salvar", cancel: "Cancelar",
    f_name: "Nome", f_url: "Endereço (https://IP:8787)", f_token: "Token (SHUTUP_AND_RUN_TOKEN do servidor)",
    f_fp: "Impressão digital do certificado (SHA-256)", read_fp: "Ler do servidor",
    fp_note: "e conferir com a que a instalação imprimiu.",
    token_keep: "Deixe vazio para manter o token salvo.", token_new: "Fica só neste PC, em monitor.json (modo 600). Não é mostrado de novo.",
    fp_read: "Lida: {}. Confira com o que a instalação do servidor imprimiu antes de salvar.",
    none: "Nenhum servidor ainda. Adicione um com endereço, token e a impressão digital do certificado.",
    first: "Lendo…", slots: "Vagas", free: "livres: {}", state: "Estado", accepting: "Aceitando",
    draining: "Pausado (draining)", load: "Carga (1 min)", cpus: "{} CPUs", memory: "Memória disponível",
    disk: "Disco livre", min_total: "mínimo {} · total {}", min: "mínimo {}", cleanup: "Última limpeza",
    never: "nunca", cleaned: "{} imagens, {} liberados", shortage: "Falta {}: {} livre, precisa de {}. Novas tarefas são recusadas até passar.",
    chart_slots: "Vagas usadas, últimos 30 min", chart_mem: "Memória disponível, últimos 30 min",
    used: "usadas", total: "total", available: "disponível", minimum: "mínimo", ago_30: "-30 min", now: "agora",
    jobs: "Tarefas rodando", no_jobs: "Nenhuma tarefa rodando.", id: "id", job_key: "job_key", ckey: "concurrency_key",
    image: "imagem", phase: "fase", running_for: "rodando há", cpu: "CPU", mem_peak: "pico de memória",
    cancel_job: "Cancelar", confirm_cancel: "Cancelar a tarefa {} ({}) em {}?\n\nO contêiner é parado agora; o callback diz launcher_kill.",
    cancelled: "Tarefa {} cancelada.", images: "Imagens preparadas", no_images: "Nenhuma desde que o serviço iniciou. Prepare com POST /v1/images/pull (veja Docs).",
    prepare_failures: "Preparos que falharam: {}", refusals: "Recusas desde que o serviço iniciou", no_refusals: "Nenhuma.",
    ended: "Tarefas encerradas no histórico", averages: "Pulls: {} (média {} s) · inícios: {} (média {} s)",
    server: "Servidor", url: "Endereço", fingerprint: "Impressão digital", checked: "Última leitura", ok_at: "Última resposta",
    edit: "Editar", remove: "Remover", confirm_remove: "Remover {} deste monitor? O token sai deste PC.",
    retry: "Tentar de novo", retry_warn: "Cada tentativa errada conta para o banimento do servidor (auth_failures).",
    since: "desde {}", data_from: "Mostrando o que ele respondeu às {}.", stopped: "Este servidor não é mais lido até você trocar o token ou tentar de novo.",
    footer: "Cada servidor é lido a cada {} s. Gráficos: 30 minutos, só na memória deste processo. Lista: {}",
    local_down: "O processo do monitor não responde. O `shutup-and-run monitor` está rodando?",
    export_warn: "O arquivo traz os tokens dos servidores. Guarde como uma senha. Baixar?",
    imported: "Importado: {} adicionados, {} substituídos.", bad_file: "Esse arquivo não é uma exportação do monitor: {}",
    mode: "modo {}", profile: "perfil {}", starting: "iniciando", running: "rodando", pull: "pull {}",
    push_title: "Empurrar tarefas para", push_intro: "O mesmo pedido de POST /v1/jobs, enviado na quantidade escolhida, cada um uma vez. Cada {i} vira 1, 2, 3…; um job_key com {i} torna seguro enviar a mesma rajada de novo: o que o servidor já aceitou responde 200. Nada fica guardado nem é reenviado sozinho: uma tarefa recusada aparece com o motivo.",
    push_request: "Pedido (JSON)", push_count: "Quantidade", push_send: "Empurrar", push_docs: "curl e Python",
    local_load: "De uma tarefa deste PC", local_pick: "escolha um contêiner gerenciado…", local_none: "Este PC não tem contêiner gerenciado.",
    local_loaded: "Carregada {}. A política fica aqui; preencha: {}.", local_loaded_plain: "Carregada {}. A política fica aqui.",
    confirm_push: "Empurrar {} tarefa(s) para {}?", pushing: "Empurrando…", bad_json: "O pedido não é JSON: {}",
    push_done: "Enviadas {} de {}: {} aceitas (202), {} já existiam (200).", push_stopped: "Parou na primeira: todas teriam a mesma resposta.",
    push_retry: "As recusadas podem ser empurradas de novo em {} s; a mesma rajada é segura.", answers: "Respostas", accepted_jobs: "Aceitas ou já existentes",
    codes: {
      MONITOR_UNREACHABLE: "Servidor sem resposta", MONITOR_TOKEN_REJECTED: "Token errado",
      MONITOR_BANNED: "Este PC está banido no servidor", MONITOR_CERT_CHANGED: "O certificado mudou",
      MONITOR_SERVER_ERROR: "O servidor respondeu com erro",
    },
  },
}[LANG];

const $ = (id) => document.getElementById(id);
const field = (name) => $("server-form").elements.namedItem(name);
const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const fmt = (text, ...args) => { let i = 0; return text.replace(/\{\}/g, () => String(args[i++] ?? "")); };
function bytes(n) {
  if (n == null || isNaN(n)) return "–";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0; let v = Number(n);
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++; }
  return (i >= 3 ? v.toFixed(1) : Math.round(v)) + " " + units[i];
}
function span(secs) {
  secs = Math.max(0, Math.round(secs));
  const h = Math.floor(secs / 3600), m = Math.floor((secs % 3600) / 60), s = secs % 60;
  if (h) return `${h}h ${String(m).padStart(2, "0")}m`;
  if (m) return `${m}m ${String(s).padStart(2, "0")}s`;
  return `${s}s`;
}
const clock = (unix) => new Date(unix * 1000).toLocaleTimeString(LANG === "pt" ? "pt-BR" : "en", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const when = (unix) => new Date(unix * 1000).toLocaleString(LANG === "pt" ? "pt-BR" : "en");

let state = null;
let selected = store.get("monitor.selected");
let editing = null;

async function call(path, body) {
  const options = body === undefined ? { method: "POST" } : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) };
  let response;
  try { response = await fetch(path, options); } catch (_) { return { ok: false, data: { error: T.local_down } }; }
  const text = await response.text();
  let data;
  try { data = JSON.parse(text); } catch (_) { data = { error: text || String(response.status) }; }
  return { ok: response.ok && data.ok !== false, data, response, text };
}

function flash(text, cls) {
  const el = $("flash");
  el.textContent = text;
  el.className = "flash " + (cls || "");
  el.hidden = !text;
}

async function refresh() {
  try {
    const response = await fetch("/api/state?lang=" + LANG, { cache: "no-store" });
    state = await response.json();
    if ($("flash").textContent === T.local_down) flash("");
  } catch (_) {
    flash(T.local_down, "bad");
  }
  render();
}

function level(s) {
  if (s.code) return "bad";
  if (!s.health) return "";
  if (s.health.draining || (s.health.machine && s.health.machine.shortage)) return "warn";
  return "ok";
}

function render() {
  if (!state) return;
  const servers = state.servers || [];
  if (!servers.some((s) => s.name === selected)) selected = servers.length ? servers[0].name : null;
  $("servers").innerHTML = servers.map((s) => {
    const h = s.health;
    const line = s.code ? esc(T.codes[s.code] || s.code) : h ? esc(`${h.slots_used}/${h.slots_total} ${T.slots.toLowerCase()}`) : esc(T.first);
    const age = s.checked_at ? esc(span(state.now - s.checked_at)) : "";
    return `<button type="button" class="chip${s.name === selected ? " selected" : ""}" data-select="${esc(s.name)}">
      <span class="name"><span class="dot ${level(s)}"></span>${esc(s.name)}</span>
      <span class="small ${s.code ? "bad" : "muted"}">${line}</span>
      <span class="small muted">${age}</span></button>`;
  }).join("");
  const s = servers.find((x) => x.name === selected);
  $("detail").innerHTML = s ? detail(s) : `<div class="card empty muted">${esc(T.none)}</div>`;
  $("footer").textContent = fmt(T.footer, state.poll_secs, state.file);
  $("push-card").hidden = !s;
  $("push-target").textContent = s ? s.name : "";
}

function detail(s) {
  let out = "";
  if (s.code) {
    out += `<div class="card banner"><h2 class="bad">${esc(T.codes[s.code] || s.code)}</h2>`;
    if (s.failing_since) out += `<p class="muted">${esc(fmt(T.since, when(s.failing_since)))}${s.ok_at ? " · " + esc(fmt(T.data_from, clock(s.ok_at))) : ""}</p>`;
    if (s.detail) out += `<p><code>${esc(s.detail)}</code></p>`;
    if (s.hint) out += `<p>${esc(s.hint)}</p>`;
    if (s.stopped) {
      out += `<p class="warn">${esc(T.stopped)}</p><div class="row">
        <button type="button" data-edit="${esc(s.name)}">${esc(T.edit)}</button>
        <button type="button" data-retry="${esc(s.name)}">${esc(T.retry)}</button>
        <span class="small muted">${esc(T.retry_warn)}</span></div>`;
    }
    out += `</div>`;
  }
  const h = s.health;
  if (!h) return out + (s.code ? "" : `<div class="card empty muted">${esc(T.first)}</div>`) + serverCard(s);
  const m = h.machine || {};
  if (m.shortage) {
    const sh = m.shortage;
    out += `<div class="card banner warn">${esc(fmt(T.shortage, sh.resource, bytes(sh.free_bytes), bytes(sh.needed_bytes)))}</div>`;
  }
  out += `<div class="tiles">`;
  out += tile(T.slots, `${h.slots_used}/${h.slots_total}`, fmt(T.free, h.slots_free), bar(h.slots_used, h.slots_total, null, h.slots_free === 0 ? "warn" : "ok"));
  out += tile(T.state, h.draining ? T.draining : T.accepting, `${fmt(T.profile, m.profile ?? "–")} · ${fmt(T.mode, h.mode ?? "–")}`, "", h.draining ? "warn" : "ok");
  out += tile(T.load, m.load1 != null ? Number(m.load1).toFixed(2) : "–", fmt(T.cpus, m.cpus ?? "–"), "", m.load1 > m.cpus ? "warn" : "");
  const memLow = m.min_free_memory_bytes && m.memory_available_bytes < m.min_free_memory_bytes;
  out += tile(T.memory, bytes(m.memory_available_bytes), fmt(T.min_total, bytes(m.min_free_memory_bytes), bytes(m.memory_total_bytes)),
    bar(m.memory_available_bytes, m.memory_total_bytes, m.min_free_memory_bytes, memLow ? "bad" : "ok"), memLow ? "bad" : "");
  const diskLow = m.min_free_disk_bytes && m.disk_free_bytes < m.min_free_disk_bytes;
  const diskNear = m.min_free_disk_bytes && m.disk_free_bytes < 2 * m.min_free_disk_bytes;
  out += tile(T.disk, bytes(m.disk_free_bytes), fmt(T.min, bytes(m.min_free_disk_bytes)), "", diskLow ? "bad" : diskNear ? "warn" : "");
  const c = m.last_cleanup;
  out += tile(T.cleanup, c ? span(state.now - c.at) : T.never, c ? fmt(T.cleaned, c.images, bytes(c.freed_bytes)) : "");
  out += `</div>`;
  out += `<div class="charts">${chartSlots(s)}${chartMemory(s)}</div>`;
  out += jobsCard(s);
  out += `<div class="cols">${imagesCard(s)}${countsCard(s)}${serverCard(s)}</div>`;
  return out;
}

function tile(label, value, sub, extra, cls) {
  return `<div class="tile"><div class="label">${esc(label)}</div><div class="value ${cls || ""}">${esc(value)}</div><div class="sub">${esc(sub || "")}</div>${extra || ""}</div>`;
}

// A bar drawn by hand: a share of the whole, and the minimum as a tick.
function bar(part, whole, min, cls) {
  if (!whole) return "";
  const w = Math.max(0, Math.min(100, (part / whole) * 100));
  const tick = min ? Math.max(0, Math.min(100, (min / whole) * 100)) : null;
  const color = cls === "bad" ? "var(--bad)" : cls === "warn" ? "var(--warn)" : "var(--ok)";
  return `<svg class="bar" viewBox="0 0 100 6" preserveAspectRatio="none" aria-hidden="true">
    <rect width="100" height="6" rx="3" fill="var(--line)"/><rect width="${w.toFixed(2)}" height="6" rx="3" fill="${color}"/>
    ${tick != null ? `<rect x="${(tick - 0.4).toFixed(2)}" width="0.8" height="6" fill="var(--limit)"/>` : ""}</svg>`;
}

// One line over the last 30 minutes, broken where the server did not answer.
const W = 600, H = 150, PAD = { l: 66, r: 8, t: 8, b: 20 };
function lineChart(points, value, top, limit, color, label) {
  const end = state.now, start = end - state.history_secs;
  const x = (at) => PAD.l + ((at - start) / (end - start)) * (W - PAD.l - PAD.r);
  const y = (v) => H - PAD.b - (top ? Math.min(v, top) / top : 0) * (H - PAD.t - PAD.b);
  let d = "", last = null;
  for (const p of points) {
    const gap = last && p.at - last.at > state.poll_secs * 3;
    d += `${!last || gap ? "M" : "L"}${x(p.at).toFixed(1)},${y(value(p)).toFixed(1)} `;
    last = p;
  }
  const grid = [0, 0.5, 1].map((f) => {
    const gy = y(top * f);
    return `<line x1="${PAD.l}" x2="${W - PAD.r}" y1="${gy}" y2="${gy}" stroke="var(--line)"/>
      <text x="${PAD.l - 6}" y="${gy + 4}" text-anchor="end" font-size="11" fill="var(--muted)">${esc(label(top * f))}</text>`;
  }).join("");
  const lim = limit ? `<line x1="${PAD.l}" x2="${W - PAD.r}" y1="${y(limit)}" y2="${y(limit)}" stroke="var(--limit)" stroke-dasharray="4 3"/>` : "";
  const dot = last ? `<circle cx="${x(last.at).toFixed(1)}" cy="${y(value(last)).toFixed(1)}" r="3" fill="${color}"/>` : "";
  return `<svg viewBox="0 0 ${W} ${H}" role="img">${grid}${lim}
    <path d="${d}" fill="none" stroke="${color}" stroke-width="2" stroke-linejoin="round"/>${dot}
    <text x="${PAD.l}" y="${H - 4}" font-size="11" fill="var(--muted)">${esc(T.ago_30)}</text>
    <text x="${W - PAD.r}" y="${H - 4}" font-size="11" text-anchor="end" fill="var(--muted)">${esc(T.now)}</text></svg>`;
}

function chartSlots(s) {
  const total = Math.max(1, ...s.history.map((p) => p.slots_total));
  return `<div class="card chart"><h3>${esc(T.chart_slots)}</h3>
    ${lineChart(s.history, (p) => p.slots_used, total, total, "var(--chart1)", (v) => String(Math.round(v)))}
    <div class="legend"><span><span class="swatch s1"></span>${esc(T.used)}</span><span><span class="swatch sl"></span>${esc(T.total)}</span></div></div>`;
}

function chartMemory(s) {
  const total = Math.max(1, ...s.history.map((p) => p.memory_total));
  const min = s.history.length ? s.history[s.history.length - 1].min_free_memory : 0;
  return `<div class="card chart"><h3>${esc(T.chart_mem)}</h3>
    ${lineChart(s.history, (p) => p.memory_available, total, min, "var(--chart2)", (v) => bytes(v))}
    <div class="legend"><span><span class="swatch s2"></span>${esc(T.available)}</span><span><span class="swatch sl"></span>${esc(T.minimum)}</span></div></div>`;
}

function jobsCard(s) {
  const jobs = (s.jobs && s.jobs.jobs) || [];
  let out = `<div class="card"><h2>${esc(T.jobs)} <span class="muted">${jobs.length}</span></h2>`;
  if (!jobs.length) return out + `<p class="muted">${esc(T.no_jobs)}</p></div>`;
  out += `<div class="table-wrap"><table><thead><tr>
    <th>${esc(T.id)}</th><th>${esc(T.job_key)}</th><th>${esc(T.ckey)}</th><th>${esc(T.image)}</th>
    <th>${esc(T.phase)}</th><th>${esc(T.running_for)}</th><th>${esc(T.cpu)}</th><th>${esc(T.mem_peak)}</th><th></th></tr></thead><tbody>`;
  for (const j of jobs) {
    let phase = j.phase === "starting" ? T.starting : j.phase === "running" ? T.running : j.phase;
    if (j.pull_total_bytes) phase += " · " + fmt(T.pull, `${Math.round((100 * (j.pull_done_bytes || 0)) / j.pull_total_bytes)}%`);
    out += `<tr><td class="mono" title="${esc(j.id)}">${esc(String(j.id).slice(0, 12))}</td>
      <td class="mono">${esc(j.job_key ?? "–")}</td><td class="mono">${esc(j.concurrency_key ?? "–")}</td>
      <td class="mono">${esc(j.image)}</td><td>${esc(phase)}</td>
      <td>${j.started_at ? esc(span(state.now - j.started_at)) : "–"}</td>
      <td>${j.cpu_ms != null ? esc((j.cpu_ms / 1000).toFixed(1) + " s") : "–"}</td>
      <td>${esc(bytes(j.memory_peak_bytes))}</td>
      <td><button type="button" class="small danger" data-cancel="${esc(j.id)}" data-key="${esc(j.job_key ?? "")}">${esc(T.cancel_job)}</button></td></tr>`;
  }
  return out + `</tbody></table></div></div>`;
}

function imagesCard(s) {
  const m = s.metrics || {};
  const images = Object.entries(m.images || {}).sort((a, b) => b[1] - a[1]);
  let out = `<div class="card"><h2>${esc(T.images)}</h2>`;
  if (!images.length) out += `<p class="muted small">${esc(T.no_images)}</p>`;
  else out += `<table><tbody>${images.map(([image, at]) => `<tr><td class="mono">${esc(image)}</td><td class="muted">${esc(when(at))}</td></tr>`).join("")}</tbody></table>`;
  if (m.prepare_failures) out += `<p class="bad small">${esc(fmt(T.prepare_failures, m.prepare_failures))}</p>`;
  return out + `</div>`;
}

function countsCard(s) {
  const m = s.metrics || {};
  const list = (obj) => {
    const rows = Object.entries(obj || {}).filter(([, n]) => n > 0).sort((a, b) => b[1] - a[1]);
    return rows.length ? `<table><tbody>${rows.map(([k, n]) => `<tr><td class="mono">${esc(k)}</td><td>${esc(n)}</td></tr>`).join("")}</tbody></table>` : `<p class="muted small">${esc(T.no_refusals)}</p>`;
  };
  const avg = (sum, n) => (n ? (sum / n).toFixed(1) : "–");
  return `<div class="card"><h2>${esc(T.refusals)}</h2>${list(m.refusals)}
    <h2>${esc(T.ended)}</h2>${list(m.ended)}
    <p class="muted small">${esc(fmt(T.averages, m.pulls ?? 0, avg(m.pull_secs, m.pulls), m.starts ?? 0, avg(m.start_secs, m.starts)))}</p></div>`;
}

function serverCard(s) {
  return `<div class="card"><h2>${esc(T.server)}</h2><dl class="kv">
    <dt>${esc(T.url)}</dt><dd class="mono">${esc(s.url)}</dd>
    ${s.fingerprint ? `<dt>${esc(T.fingerprint)}</dt><dd class="mono">${esc(s.fingerprint)}</dd>` : ""}
    <dt>${esc(T.checked)}</dt><dd>${s.checked_at ? esc(clock(s.checked_at)) : "–"}</dd>
    <dt>${esc(T.ok_at)}</dt><dd>${s.ok_at ? esc(clock(s.ok_at)) : "–"}</dd></dl>
    <div class="row"><button type="button" data-edit="${esc(s.name)}">${esc(T.edit)}</button>
    <button type="button" class="danger" data-remove="${esc(s.name)}">${esc(T.remove)}</button></div></div>`;
}

// ---- actions

document.addEventListener("click", async (event) => {
  const el = event.target.closest("button");
  if (!el) return;
  const d = el.dataset;
  if (d.select) {
    selected = d.select; store.set("monitor.selected", selected); render();
  } else if (d.cancel) {
    if (!confirm(fmt(T.confirm_cancel, d.cancel, d.key || "–", selected))) return;
    el.disabled = true;
    const r = await call("/api/cancel", { name: selected, id: d.cancel });
    flash(r.ok ? fmt(T.cancelled, d.cancel) : [r.data.error, r.data.hint].filter(Boolean).join(" — "), r.ok ? "ok" : "bad");
    setTimeout(refresh, 1500);
  } else if (d.retry) {
    const r = await call("/api/servers/retry", { name: d.retry });
    if (!r.ok) flash(r.data.error, "bad");
    setTimeout(refresh, 1500);
  } else if (d.remove) {
    if (!confirm(fmt(T.confirm_remove, d.remove))) return;
    const r = await call("/api/servers/remove", { name: d.remove });
    flash(r.ok ? "" : r.data.error, "bad");
    refresh();
  } else if (d.edit) {
    openForm(state.servers.find((s) => s.name === d.edit));
  }
});

function openForm(server) {
  editing = server || null;
  const form = $("server-form");
  form.reset();
  $("form-title").textContent = server ? fmt(T.edit_title, server.name) : T.add_title;
  field("name").value = server ? server.name : "";
  field("name").readOnly = !!server;
  field("url").value = server ? server.url : "";
  field("fingerprint").value = server ? server.fingerprint : "";
  field("token").required = !server;
  $("token-note").textContent = server ? T.token_keep : T.token_new;
  $("form-error").hidden = true;
  $("form-dialog").showModal();
}

$("server-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = event.target;
  const r = await call("/api/servers", {
    name: field("name").value, url: field("url").value, token: field("token").value, fingerprint: field("fingerprint").value,
  });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("token").value = "";
  $("form-dialog").close();
  selected = field("name").value.trim(); store.set("monitor.selected", selected);
  flash("");
  setTimeout(refresh, 800);
});

$("read-fp").addEventListener("click", async () => {
  const form = $("server-form");
  const r = await call("/api/fingerprint", { url: field("url").value });
  if (!r.ok) { $("form-error").textContent = r.data.error; $("form-error").hidden = false; return; }
  field("fingerprint").value = r.data.fingerprint;
  $("form-error").textContent = fmt(T.fp_read, r.data.fingerprint);
  $("form-error").className = "warn small";
  $("form-error").hidden = false;
});

$("form-cancel").addEventListener("click", () => { $("server-form").token.value = ""; $("form-dialog").close(); });
$("add").addEventListener("click", () => openForm(null));

$("export").addEventListener("click", async () => {
  if (!confirm(T.export_warn)) return;
  const response = await fetch("/api/export", { method: "POST" });
  const blob = await response.blob();
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = "shutup-and-run-monitor.json";
  document.body.appendChild(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
});

$("import").addEventListener("change", async (event) => {
  const file = event.target.files[0];
  event.target.value = "";
  if (!file) return;
  let book;
  try { book = JSON.parse(await file.text()); } catch (e) { flash(fmt(T.bad_file, e.message), "bad"); return; }
  const r = await call("/api/import", book);
  flash(r.ok ? fmt(T.imported, r.data.added, r.data.replaced) : fmt(T.bad_file, r.data.error), r.ok ? "ok" : "bad");
  refresh();
});

// ---- a burst

const EXAMPLE = {
  image: "alpine:latest",
  command: ["sh", "-c", "echo lote $LOTE; sleep 20"],
  env: { LOTE: "{i}" },
  job_key: "teste-{i}",
  concurrency_key: "teste",
  timeout_secs: 300,
};

$("push-send").addEventListener("click", async () => {
  const out = $("push-result");
  let request;
  try { request = JSON.parse($("push-request").value); } catch (e) { out.innerHTML = `<p class="bad">${esc(fmt(T.bad_json, e.message))}</p>`; return; }
  const count = Number($("push-count").value) || 1;
  if (!confirm(fmt(T.confirm_push, count, selected))) return;
  $("push-send").disabled = true;
  out.innerHTML = `<p class="muted">${esc(T.pushing)}</p>`;
  const r = await call("/api/push", { name: selected, request, count });
  $("push-send").disabled = false;
  if (!r.ok) { out.innerHTML = `<p class="bad">${esc([r.data.error, r.data.hint].filter(Boolean).join(" — "))}</p>`; return; }
  const d = r.data;
  let html = `<p class="${d.accepted || d.already_there ? "ok" : "warn"}">${esc(fmt(T.push_done, d.sent, d.asked, d.accepted, d.already_there))}</p>`;
  if (d.stopped_early) html += `<p class="warn">${esc(T.push_stopped)}</p>`;
  const p = d.first_problem;
  if (p) html += `<p class="bad"><code>${esc([p.status || "", p.reason, p.error].filter(Boolean).join(" "))}</code>${p.hint ? " — " + esc(p.hint) : ""}</p>`;
  if (d.retry_after) html += `<p class="muted">${esc(fmt(T.push_retry, d.retry_after))}</p>`;
  html += `<h3>${esc(T.answers)}</h3><table><tbody>${Object.entries(d.by_answer).map(([k, n]) => `<tr><td class="mono">${esc(k)}</td><td>${esc(n)}</td></tr>`).join("")}</tbody></table>`;
  const ok = d.jobs.filter((j) => j.id);
  if (ok.length) {
    html += `<h3>${esc(T.accepted_jobs)}</h3><div class="table-wrap"><table><tbody>${ok.slice(0, 50).map((j) =>
      `<tr><td>${esc(j.i)}</td><td class="mono">${esc(j.job_key ?? "–")}</td><td class="mono">${esc(j.id)}</td><td>${esc(j.status)}</td></tr>`).join("")}</tbody></table></div>`;
  }
  out.innerHTML = html;
  setTimeout(refresh, 1500);
});

$("local-load").addEventListener("click", async () => {
  const note = $("local-note");
  note.className = "small muted"; note.textContent = "…";
  const r = await call("/api/local/tasks", {});
  if (!r.ok) { note.className = "small bad"; note.textContent = r.data.error; return; }
  if (!r.data.names.length) { note.textContent = T.local_none; return; }
  const list = $("local-list");
  list.innerHTML = `<option value="">${esc(T.local_pick)}</option>` + r.data.names.map((n) => `<option>${esc(n)}</option>`).join("");
  list.hidden = false; note.textContent = "";
});

$("local-list").addEventListener("change", async (event) => {
  const name = event.target.value;
  if (!name) return;
  const note = $("local-note");
  const r = await call("/api/local/task", { name });
  if (!r.ok) { note.className = "small bad"; note.textContent = r.data.error; return; }
  $("push-request").value = JSON.stringify(r.data.request, null, 2);
  note.className = r.data.secrets.length ? "small warn" : "small ok";
  note.textContent = r.data.secrets.length ? fmt(T.local_loaded, name, r.data.secrets.join(", ")) : fmt(T.local_loaded_plain, name);
});

// ---- start

$("add").textContent = T.add;
$("export").textContent = T.export;
document.querySelector("#import-label span").textContent = T.import;
$("docs-link").textContent = T.docs;
$("docs-link").href = "/docs?lang=" + LANG;
document.documentElement.lang = LANG === "pt" ? "pt-BR" : "en";
$("lang").textContent = LANG === "pt" ? "EN" : "PT";
$("lang").addEventListener("click", () => { store.set("monitor.lang", LANG === "pt" ? "en" : "pt"); location.reload(); });
$("read-fp").textContent = T.read_fp;
$("form-save").textContent = T.save;
$("form-cancel").textContent = T.cancel;
$("push-send").textContent = T.push_send;
$("local-load").textContent = T.local_load;
$("push-docs").textContent = T.push_docs;
$("push-docs").href = "/docs?lang=" + LANG + "#push";
$("push-request").value = JSON.stringify(EXAMPLE, null, 2);
document.querySelectorAll("[data-t]").forEach((el) => { el.textContent = T[el.dataset.t]; });
refresh();
setInterval(refresh, 5000);
