// Every server's tasks in one table, and the dialog of one.
import { $, ask, esc, fmt, openDialog, pauseFor, pauseSecs, stamp, when } from "/ui/core.js";
import { call, flash, note, selected, serverName, stale, state, T } from "/page/state.js";
import { onElsewhere } from "/page/repeats.js";
import { openRepeatEnvironment, repeatEditor } from "/page/repeat_edit.js";
import { CRON_DAY, openPush, repeatButton } from "/page/push.js";
import { refresh, selectServer } from "/page/fleet.js";

export const notices = {REPEAT_SERVER_STALE:T.task_stale, REPEAT_OVERDUE:T.task_late,
  REPEAT_WARNING:T.recent_failure, REPEAT_START_FAILED:T.failed_start, REPEAT_FAILING:T.task_failing, REPEAT_NO_SUCCESS:T.task_no_success, REPEAT_LONG_RUNNING:T.task_long};
$("fleet-filter").placeholder = T.task_search;
$("fleet-filter").setAttribute("aria-label", T.task_search);
$("kv-name").setAttribute("aria-label", T.kv_name);
$("kv-value").setAttribute("aria-label", T.kv_value);
for (const label of [T.task_attention,T.task_due,T.server,T.client_name]) $("fleet-sort").add(new Option(label));
$("fleet-sort").setAttribute("aria-label", T.sort_by);
$("fleet-filter").oninput = $("fleet-sort").onchange = renderFleet;
export function renderFleet() {
  if (!state) return;
  const alerts = state.operations?.attention || [];
  const byTask=new Map();
  for(const alert of alerts) {
    const key=JSON.stringify([alert.server,alert.id]);
    if (!byTask.has(key)) byTask.set(key,[]);
    byTask.get(key).push(notices[alert.code]);
  }
  const rows = [];
  const query = $("fleet-filter").value.trim().toLowerCase();
  for (const s of state.servers) {
    const list = s.repeats?.repeats || [];
    const down = stale(s) || s.code || s.repeats_failed || (s.health?.repeats && !s.repeats);
    for (const r of list) {
      const flags = down ? [T.task_stale] : byTask.get(JSON.stringify([s.name,r.id])) || [];
      const client = r.metadata?.client || "";
      const tags = (r.metadata?.tags || []).join(", ");
      const name = r.job_key || r.label || r.image || r.id || "–";
      const status = T.repeat_states?.[r.state] || r.state || "";
      const text = [name,r.label,r.image,r.id,client,tags,serverName(s),s.name,status,r.state,...flags].join(" ").toLowerCase();
      if (!text.includes(query)) continue;
      rows.push({s,r,name,client,tags,status,flags});
    }
  }
  const sort = $("fleet-sort").selectedIndex;
  rows.sort((a,b)=>[b.flags.length-a.flags.length,(a.r.next_at??Infinity)-(b.r.next_at??Infinity),
    serverName(a.s).localeCompare(serverName(b.s)),a.client.localeCompare(b.client)][sort] || a.name.localeCompare(b.name));
  $("fleet-count").textContent = rows.length + (alerts.length ? " · "+T.task_attention+" "+alerts.length : "");
  $("fleet-list").innerHTML = '<table class="cards"><thead><tr>'+[T.automations,T.client_name,T.server,T.state,T.task_due,T.actions].map(x=>'<th>'+esc(x)+'</th>').join("")+
    '</tr></thead><tbody>'+rows.map(({s,r,name,client,tags,status,flags})=>
      `<tr><td data-label="${esc(T.automations)}"><div>${esc(name)}<div class="small muted">${esc(r.image||"")}</div></div></td>
      <td data-label="${esc(T.client_name)}"><div>${esc(client) || "–"}<div class="small muted">${esc(tags)}</div></div></td>
      <td data-label="${esc(T.server)}"><div>${esc(serverName(s))}</div></td>
      <td data-label="${esc(T.state)}"><div>${esc(status)}<div class="warn small">${esc(flags.join(" · "))}</div></div></td>
      <td data-label="${esc(T.task_due)}"><div>${r.next_at ? esc(when(r.next_at)) : "–"}</div></td>
      <td class="actions">${r.stats ? `<button data-fleet="${esc(r.id)}" data-machine="${esc(s.name)}">${esc(T.manage_task)}</button>` : r.id ? esc(T.task_legacy) : ""}</td></tr>`).join("")+"</tbody></table>";
}
let task = null;
function showTask(a) {
  task=a;
  $("auto-title").textContent=[a.name,a.definition.job_key || a.definition.image].filter(Boolean).join(" · ");
  $("auto-editor").hidden=!a.id;
  $("auto-note").textContent="";
  $("auto-info").textContent="";
  $("auto-history").closest("details").open=false;
  $("auto-target").replaceChildren(...state.servers.map(s=>new Option(serverName(s),s.name)));
  $("auto-target").value=a.name || selected;
  openDialog($("automation-dialog"));
}
export async function manageTask(name,id) {
  const s=state.servers.find(s=>s.name===name);
  const r=s?.repeats?.repeats.find(r=>r.id===id);
  if (!r) return;
  const target={name,id,binding:s.binding};
  const result=await call("/api/automations/manage",target);
  if (!result.ok || !result.data.data?.definition || !Array.isArray(result.data.data.history?.recent)) {flash(T.task_error,"warn");refresh();return;}
  if ($("automation-dialog").open) return;
  const {definition,history:h,needs_command,needs_callback}=result.data.data;
  const current = result.data.data;
  const paused = current.paused ?? (r.state === "paused");
  showTask({...target,definition,paused,revision:current.revision,needs_command,needs_callback});
  $("auto-info").textContent=fmt(T.task_stats,h.runs_24h,h.success_pct?.toFixed(1)??"–",h.average_secs??"–",h.consecutive_failures,h.last_success?when(h.last_success):"–")+
    (paused?" · "+(current.paused_until?when(current.paused_until):T.task_indefinite):"")+(r.active?" · "+T.task_active:"");
  $("auto-history").innerHTML='<table><tbody>'+h.recent.map(j=>`<tr><td>${esc(when(j.started_at))}</td>
   <td>${esc(j.reason||T.task_active)}</td><td>${esc(j.exit_code??"–")}</td><td><button data-log="${esc(j.id)}" data-server="${esc(name)}">${esc(T.log)}</button></td></tr>`).join("")+"</tbody></table>";
  const p=definition.repeat,m=definition.metadata||{};
  $("auto-client").value=m.client||"";
  $("auto-tags").value=(m.tags||[]).join(", ");
  $("auto-description").value=m.description||"";
  $("interval-fields").hidden=!!p.cron;
  $("cron-fields").hidden=!p.cron;
  $("auto-cron").value=p.cron||"";
  $("auto-secs").value=p.after_secs||"";
  $("auto-night").value=p.night_hours||"";
  $("auto-night-secs").value=p.night_after_secs||"";
  $("auto-yield").checked=!!p.yield;
  $("auto-pause").textContent=paused?T.task_resume:T.task_pause;
  $("until-label").hidden=paused;
  $("auto-until").value="";
}
// Pause or resume from the list (0.4.8), by the revision read just now.
export async function pauseRepeat(name,id) {
  const s=state.servers.find(s=>s.name===name);
  const r=s?.repeats?.repeats.find(r=>r.id===id);
  if (!r) return;
  const target={name,id,binding:s.binding};
  const read=await call("/api/automations/manage",target);
  const current=read.data?.data;
  if (!read.ok || current?.revision===undefined) {flash(T.task_error,"warn");refresh();return;}
  const paused=current.paused ?? (r.state==="paused");
  const label=r.label||r.job_key||r.image||r.id;
  const twice=paused?onElsewhere(name,r):"";
  const answer=await ask({text:fmt(paused?T.confirm_resume_repeat:T.confirm_pause_repeat,label)+(twice?" "+fmt(T.resume_twice,twice):""),danger:!!twice,ok:paused?T.task_resume:T.task_pause,choices:paused?undefined:pauseFor()});
  if (!answer) return;
  const secs=paused?null:pauseSecs(answer);
  const edit={revision:current.revision,paused:!paused,...(secs?{until:state.now+secs}:{})};
  const result=await call("/api/automations/manage",{...target,edit});
  if (result.ok && result.data.data?.revision===current.revision+1) flash(paused?fmt(T.repeat_resumed,label):secs?fmt(T.repeat_paused_until,label,stamp(edit.until)):fmt(T.repeat_paused,label),"ok");
  else flash(result.status>=400 && result.status<500 ? T.task_error:T.task_unknown,"warn");
  refresh();
}
$("automation-dialog").onclose=()=>{task=null;};
$("auto-env").onclick=()=>{const a=task;if (!a?.id) return;$("automation-dialog").close();openRepeatEnvironment(a.name,a.id);};
$("env-auto").onclick=async()=>{const e=repeatEditor;if (!e || e.busy) return;$("repeat-env-dialog").close();await manageTask(e.name,e.id);};
async function changeTask(pause) {
  const a=task;
  if (!a || a.busy) return;
  a.busy=true;
  try {
    const edit={revision:a.revision};
    let details=a.name+" · "+a.id+"\n";
    if (pause) {
      edit.paused=!a.paused;
      details+=$("auto-pause").textContent;
      const row=a.paused&&state.servers.find(s=>s.name===a.name)?.repeats?.repeats.find(r=>r.id===a.id);
      const twice=row?onElsewhere(a.name,row):"";
      if (twice) details+="\n\n"+fmt(T.resume_twice,twice);
      if (edit.paused && $("auto-until").value) {
        edit.until=Math.floor(new Date($("auto-until").value).getTime()/1000);
        if (!(edit.until>state.now)) {note("auto-note",T.task_error,"bad");return;}
        details+=" · "+when(edit.until);
      }
    } else {
      edit.metadata={client:$("auto-client").value,description:$("auto-description").value,
        tags:$("auto-tags").value.split(",").map(t=>t.trim()).filter(Boolean)};
      edit.repeat=a.definition.repeat.cron ? {cron:$("auto-cron").value.trim()} : {after_secs:Number($("auto-secs").value),yield:$("auto-yield").checked};
      if (!edit.repeat.cron && ($("auto-night").value || $("auto-night-secs").value)) {
        edit.repeat.night_hours=$("auto-night").value;
        edit.repeat.night_after_secs=Number($("auto-night-secs").value);
      }
      details+=JSON.stringify(edit,null,2);
      if (edit.repeat.cron) {
        const p=await call("/api/cron",{name:a.name,cron:edit.repeat.cron});
        if (task!==a) return;
        if (!p.ok || !p.data.next.length) {note("auto-note",T.task_error,"bad");return;}
        details+="\n"+fmt(T.cron_next,p.data.next.slice(0,3).map(n=>CRON_DAY.format(new Date((n.at+n.offset_secs)*1000))).join(" · "))+" "+(p.data.server_clock?T.cron_server_clock:T.cron_local_clock);
      }
    }
    if (!await ask({text:fmt(T.task_review,a.name),details,ok:T.save}) || task!==a) return;
    const result=await call("/api/automations/manage",{name:a.name,id:a.id,binding:a.binding,edit});
    if (task!==a) return;
    if (result.ok && result.data.data?.revision===a.revision+1) {
      $("automation-dialog").close();flash(fmt(T.task_saved,a.revision+1),"ok");
    } else note("auto-note",result.status>=400 && result.status<500 ? T.task_error:T.task_unknown,"warn");
    refresh();
  } finally {a.busy=false;}
}
$("auto-pause").onclick=()=>changeTask(true);
$("auto-save").onclick=()=>changeTask(false);
$("auto-export").onclick=()=>{
  const link=document.createElement("a");
  link.href=URL.createObjectURL(new Blob([JSON.stringify(task.definition,null,2)],{type:"application/json"}));
  link.download="automation.json"; link.click(); setTimeout(()=>URL.revokeObjectURL(link.href),1000);
};
$("fleet-import").onclick=()=>$("fleet-file").click();
$("fleet-file").onchange=async e=>{
  const file=e.target.files[0];e.target.value="";
  if (!file) return;
  try {
    if (file.size>65536) throw Error();
    const definition=JSON.parse(await file.text());
    const result=await call("/api/automations/validate",definition);
    if (!result.ok) throw Error();
    showTask({definition});
    $("auto-info").textContent=JSON.stringify(definition);
  } catch {flash(T.task_bad,"bad");}
};
$("auto-copy").onclick=async()=>{
  const a=task,name=$("auto-target").value;
  const v=await call("/api/automations/validate",a.definition);
  if (a!==task) return;
  if (!v.ok) {note("auto-note",T.task_bad,"bad");return;}
  const {request:req,names}=v.data;
  const image=await call("/api/images/state",{name,image:req.image});
  if (task!==a || name!==$("auto-target").value) return;
  if (!image.ok || image.data.answer?.state!=="ready") {note("auto-note",T.task_missing,"bad");return;}
  const warning=(a.needs_command||a.needs_callback?T.task_excluded+"\n":"")+T.copy_warning;
  if (!await ask({text:warning,details:name+"\n"+JSON.stringify(req,null,2)+"\n"+names.join(", "),ok:T.copy_task})) return;
  req.env=Object.fromEntries(names.map(k=>[k,""]));
  if (!selectServer(name)) return;
  $("push-request").value=JSON.stringify(req,null,2);
  $("required-env").value=JSON.stringify(Object.fromEntries(names.map(k=>[k,false])),null,2);
  $("push-count").value="1";repeatButton();
  $("automation-dialog").close();
  $("push-checks").textContent="";
  note("push-result",warning+" "+T.task_required+" "+names.join(", "),"warn");
  openPush();
};
