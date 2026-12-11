// No values from the server enter this form. Only explicit set/remove rows
// produce a delta; an untouched blank field means keep, not delete.
export function environmentDelta(rows) {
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
  if (!Object.keys(set).length && !remove.length) throw new Error('no changes');
  return {set, remove};
}
export function editOutcome(metadata, pending) {
  if (metadata.edit_id === pending.edit_id && metadata.revision === pending.revision + 1) return 'confirmed';
  return metadata.revision > pending.revision ? 'conflict' : 'unknown';
}
