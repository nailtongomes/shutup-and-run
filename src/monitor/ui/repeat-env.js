// Only what the person changed produces a delta. From a server of 0.3.11 a
// row starts with its value (a stored one as {{kv.NAME}}), and one left as
// it was is kept; from an older one only the names come, a blank field means
// keep, and only an explicit Replace or Remove changes it.

// A text a <textarea> does not give back as it got it: shown as JSON.
export const needsJson = (value) => /[\r\u0000-\u0008\u000b-\u001f]/.test(value);
// How a value enters its field; `was` is what the field is compared to.
export function shownValue(value) {
  const json = needsJson(value);
  return {json, text: json ? JSON.stringify(value) : value};
}
// What a row with its value asks for: nothing unless it changed.
export function rowMode(row) {
  if (row.removed) return 'remove';
  return row.fresh || row.text !== row.was.text || row.json !== row.was.json ? 'set' : 'keep';
}
export function environmentDelta(rows, optional = false) {
  const set = Object.create(null), remove = [], names = new Set();
  for (const row of rows) {
    if (!/^[A-Za-z_][A-Za-z0-9_]{0,255}$/.test(row.name) || names.has(row.name)) throw new Error('invalid or duplicate environment name');
    names.add(row.name);
    if (row.mode === 'keep') continue;
    if (row.mode === 'remove') { remove.push(row.name); continue; }
    if (row.mode !== 'set') throw new Error('invalid environment operation');
    let value = row.text;
    if (row.json) { try { value = JSON.parse(value); } catch { throw new Error(`invalid JSON string for ${row.name}`); } }
    if (typeof value !== 'string') throw new Error(`expected a string for ${row.name}`);
    set[row.name] = value;
  }
  if (!optional && !Object.keys(set).length && !remove.length) throw new Error('no changes');
  return {set, remove};
}
// 0.3.8: the rest of the request. A field left as shown is kept; a changed
// one is sent; an emptied one is removed (null), but the image. The command
// and the callback are never shown: only an explicit Replace or Remove
// changes them, as with the environment.
export const SHOWN_FIELDS = ['image', 'timeout_secs', 'cpu', 'memory', 'shm', 'concurrency_key'];
export function requestDelta(current, form) {
  const out = Object.create(null);
  for (const field of SHOWN_FIELDS) {
    const was = current[field] == null ? '' : String(current[field]);
    const now = String(form[field] ?? '').trim();
    if (now === was) continue;
    if (now === '') {
      if (field === 'image') throw new Error('the image is required');
      out[field] = null;
      continue;
    }
    const number = ['timeout_secs', 'cpu'].includes(field) || (['memory', 'shm'].includes(field) && /^\d+$/.test(now));
    if (number) {
      const n = Number(now);
      if (!Number.isFinite(n) || n <= 0 || (field !== 'cpu' && !Number.isInteger(n))) throw new Error(`invalid ${field}`);
      out[field] = n;
    } else out[field] = now;
  }
  if (form.command_mode === 'remove') out.command = null;
  else if (form.command_mode === 'set') {
    let command;
    try { command = JSON.parse(form.command); } catch { throw new Error('the command is a JSON list of strings'); }
    if (!Array.isArray(command) || !command.every((arg) => typeof arg === 'string')) throw new Error('the command is a JSON list of strings');
    out.command = command;
  } else if (form.command_mode !== 'keep') throw new Error('invalid command operation');
  if (form.callback_mode === 'remove') out.callback_url = null;
  else if (form.callback_mode === 'set') {
    const url = String(form.callback ?? '').trim();
    if (!url) throw new Error('a callback address is required');
    out.callback_url = url;
  } else if (form.callback_mode !== 'keep') throw new Error('invalid callback operation');
  return out;
}
export function editOutcome(metadata, pending) {
  if (metadata.edit_id === pending.edit_id && metadata.revision === pending.revision + 1) return 'confirmed';
  return metadata.revision > pending.revision ? 'conflict' : 'unknown';
}
