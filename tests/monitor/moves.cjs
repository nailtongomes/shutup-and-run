// A repeat moved to another server, and the cards' fixed order (0.4.14), in a
// real browser, in both languages, on a desktop and a phone. The scene's
// servers are changed on the way to the page; the mover's own tests are in
// src/monitor/moves.rs.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const URL = process.env.URL, SHOTS = process.env.SHOTS;

async function check(browser, lang, width) {
  const context = await browser.newContext({viewport:{width, height:900}, reducedMotion:'reduce', deviceScaleFactor: SHOTS ? 2 : 1});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.on('console', m => { if (m.type() === 'error' && !/409/.test(m.text())) errors.push(m.text()); });
  await page.addInitScript(l => { localStorage.setItem('monitor.lang', l); localStorage.setItem('monitor.selected', 'vm-10'); }, lang);
  const shot = async name => SHOTS && page.screenshot({path:`${SHOTS}/${name}-${lang}-${width}.png`});
  const fits = async selector => assert(await page.locator(selector).evaluate(d => d.scrollWidth <= d.clientWidth + 1), selector + ' scrolls sideways');
  let turn = 0, moves = [], refuse = null;
  const sent = [];
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({url:route.request().url().replace(/&since=\w+/, '')});
    const snapshot = await response.json();
    const base = snapshot.servers.find(s => s.name === 'rpa-server');
    const make = (name, os, change = () => {}) => {
      const s = structuredClone(base);
      Object.assign(s, {name, display_name:null, binding:'b-' + name, labels:[]});
      s.health.version = '0.4.14';
      s.health.machine.os = os;
      s.repeats.limit = 8;
      s.repeats.repeats = s.repeats.repeats.map(r => ({...r, id:r.id.slice(0, -2) + name.length.toString().padStart(2, '0'), job_key:`${name}-${r.job_key}`, stats:{finished_24h:5}, active:r.state === 'running'}));
      change(s);
      return s;
    };
    const down = s => { s.health = null; s.code = 'UNREACHABLE'; s.error = 'no answer'; };
    const servers = [
      make('win-a', 'windows'),
      make('vm-10', 'linux', s => { s.repeats.repeats[1].job_key = 'acme-daily'; }),
      make('vm-2', 'linux', s => { s.labels = ['residential IP']; if (turn === 1) s.health.machine.disk_free_bytes = 1; }),
      make('Arm-1', 'linux', s => { s.health.version = '0.4.13'; if (turn === 2) down(s); }),
      make('vm-3', 'linux', s => { s.repeats.repeats[1].job_key = 'acme-daily'; }),
    ];
    if (turn === 1) servers.reverse();
    await route.fulfill({json:{...snapshot, servers, moves}});
  });
  await page.route('**/api/repeats/move', route => {
    sent.push(route.request().postDataJSON());
    if (refuse) return route.fulfill({status:409, json:refuse});
    const body = route.request().postDataJSON();
    moves = [{name:'Filing queue X', from:body.name, repeat:body.id, to:body.to, copy:'c0', phase:'testing', test:true, was_paused:false, since:Math.floor(Date.now() / 1000), trouble_since:null, trouble:null, why:null}];
    return route.fulfill({json:{ok:true}});
  });
  await page.route('**/api/repeats/move/act', route => { sent.push(route.request().postDataJSON()); moves = []; return route.fulfill({json:{ok:true}}); });
  await page.goto(URL);
  const order = () => page.locator('#servers .server-card [data-select]').evaluateAll(rows => rows.map(r => r.dataset.select));
  const fixed = ['Arm-1', 'vm-2', 'vm-3', 'vm-10', 'win-a'];
  await page.locator('#servers .server-card').nth(4).waitFor();
  // Linux first, by name, whatever each one does; one that is down keeps its place, after a reload too.
  assert.deepEqual(await order(), fixed);
  for (turn of [1, 2]) {
    await page.reload();
    await page.locator('#servers .server-card').nth(4).waitFor();
    assert.deepEqual(await order(), fixed, `turn ${turn}`);
  }
  turn = 0;
  await page.reload();
  await page.locator('#servers .server-card').nth(4).waitFor();
  await shot('order');

  const row = page.locator('#repeats-card [data-repeat-row]', {hasText:'Filing queue X'}).first();
  await row.locator('[data-move-repeat]').click();
  const dialog = page.locator('#move-dialog');
  const option = name => dialog.locator(`#move-to input[value="${name}"]`);
  assert.deepEqual(await dialog.locator('#move-to input').evaluateAll(all => all.map(i => i.value)), ['Arm-1', 'vm-2', 'vm-3', 'win-a']);
  // What stops a server is said on it: an old release, the same name there, another system.
  for (const [name, says] of [['Arm-1', /0\.4\.13/], ['vm-3', /already|já tem/], ['win-a', /another system|outro sistema/]]) {
    assert.equal(await option(name).isDisabled(), true, name);
    assert.match(await dialog.locator('#move-to label', {has:page.locator(`input[value="${name}"]`)}).textContent(), says);
  }
  assert.match(await dialog.locator('#move-to').textContent(), /residential IP/, 'its labels help to choose');
  assert.equal(await page.locator('#move-run').isVisible(), false, 'nothing runs now');
  // Cancel closes it, and so does the x (it did not, until 1.1.0).
  for (const close of ['#move-cancel', '.dialog-x']) {
    await dialog.locator(close).click();
    assert.equal(await dialog.isVisible(), false, close);
    await row.locator('[data-move-repeat]').click();
  }
  await option('vm-2').check();
  await fits('#move-dialog');
  await shot('move');
  refuse = {ok:false, why:'NO_IMAGE', error:'not there'};
  await page.locator('#move-go').click();
  await page.locator('#move-prepare:visible').waitFor();
  assert.match(await page.locator('#move-note').textContent(), /vm-2/);
  refuse = null;
  await page.locator('#move-go').click();
  await page.locator('#moves:visible').waitFor();
  assert.deepEqual({...sent.at(-1), id:'x'}, {name:'vm-10', id:'x', binding:'b-vm-10', to:'vm-2', to_binding:'b-vm-2', test:true, cancel:false});
  assert.match(await page.locator('#moves-list').textContent(), /vm-10 → vm-2/);
  assert.equal(await row.locator('[data-move-repeat]').isDisabled(), true);
  assert.match(await row.textContent(), /being tested on vm-2|em teste em vm-2/);
  await fits('#moves');
  await shot('testing');
  // For good asks once; Cancel sends nothing.
  const before = sent.length;
  await page.locator('#moves-list [data-act=keep]').click();
  await page.locator('dialog.ask [data-close], dialog.ask button:not([type=submit])').first().click();
  assert.equal(sent.length, before);
  await page.locator('#moves-list [data-act=back]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('#moves').waitFor({state:'hidden'});
  assert.equal(sent.at(-1).act, 'back');

  // One that runs: wait for it or cancel it.
  const running = page.locator('#repeats-card [data-repeat-row]', {hasText:'Robot NF 1'}).first();
  await running.locator('[data-move-repeat]').click();
  assert.equal(await page.locator('#move-run').isVisible(), true);
  await option('vm-3').check();
  await page.locator('#move-form [name=how][value=move]').check();
  await page.locator('#move-form [name=run][value=cancel]').check();
  await page.locator('#move-go').click();
  await page.locator('#moves:visible').waitFor();
  assert.deepEqual([sent.at(-1).test, sent.at(-1).cancel, sent.at(-1).to], [false, true, 'vm-3']);
  assert.deepEqual(errors, []);
  await page.unrouteAll({behavior:'ignoreErrors'});
  await context.close();
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    await Promise.all(['en', 'pt'].flatMap(lang => [390, 1440].map(width => check(browser, lang, width))));
    console.log('moves: ok');
  } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exit(1); });
