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
// 0.4.13: a size as people write it: 1,7 or 1.7 (GiB), 1,7g, 2 GB, 512m.
// A bare number of 6 MiB or more is bytes, as a request may have it; one
// between the two is neither, and is refused. `text` is what a server of any
// version reads.
const SIZE_UNITS = {b: 1, k: 1024, m: 1024 ** 2, g: 1024 ** 3};
const LEAST_BYTES = 6 * 1024 ** 2;
export function readSize(raw) {
  const m = /^(\d+(?:[.,]\d+)?)\s*(?:([kmg])(?:i?b)?|(b))?$/i.exec(String(raw ?? '').trim());
  if (!m) return null;
  const number = m[1].replace(',', '.'), unit = (m[2] || m[3] || '').toLowerCase();
  const n = Number(number);
  if (unit) return n > 0 ? {bytes: Math.round(n * SIZE_UNITS[unit]), text: number + unit} : null;
  if (n > 0 && n <= 1024) return {bytes: Math.round(n * SIZE_UNITS.g), text: number + 'g'};
  return Number.isSafeInteger(n) && n >= LEAST_BYTES ? {bytes: n, text: number} : null;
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
    if (field === 'memory' || field === 'shm') {
      const size = readSize(now);
      if (!size) throw new Error(`invalid ${field}`);
      out[field] = /^\d+$/.test(size.text) ? size.bytes : size.text;
    } else if (field === 'timeout_secs' || field === 'cpu') {
      const n = Number(field === 'cpu' ? now.replace(',', '.') : now);
      if (!Number.isFinite(n) || n <= 0 || (field !== 'cpu' && !Number.isInteger(n))) throw new Error(`invalid ${field}`);
      out[field] = n;
    } else out[field] = now;
  }
  // Its robot's folder (1.1.0): a server before it names none.
  if (typeof current.files === 'boolean' && typeof form.files === 'boolean' && form.files !== current.files) out.files = form.files;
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
