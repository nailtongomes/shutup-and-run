// What a server allows (1.4.0), changed in a real browser, in both languages,
// on a desktop and a phone. The server's answers are made here; the calls
// through the whole of both programs are tested in src/monitor/permits.rs.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const URL = process.env.URL, SHOTS = process.env.SHOTS;

async function check(browser, lang, width) {
  const context = await browser.newContext({viewport:{width, height:900}, reducedMotion:'reduce', deviceScaleFactor: SHOTS ? 2 : 1});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.on('console', m => { if (m.type() === 'error' && !/409/.test(m.text())) errors.push(m.text()); });
  await page.addInitScript(l => { localStorage.setItem('monitor.lang', l); localStorage.setItem('monitor.selected', 'vm-1'); }, lang);
  const shot = async name => SHOTS && page.screenshot({path:`${SHOTS}/${name}-${lang}-${width}.png`});
  const fits = async selector => assert(await page.locator(selector).evaluate(d => d.scrollWidth <= d.clientWidth + 1), selector + ' scrolls sideways');
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({url:route.request().url().replace(/&since=\w+/, '')});
    const snapshot = await response.json();
    const base = snapshot.servers.find(s => s.name === 'rpa-server');
    const make = (name, os, version, health = {}) => {
      const s = structuredClone(base);
      Object.assign(s, {name, display_name:null, binding:'b-' + name, labels:[]});
      Object.assign(s.health, {version, ...health});
      s.health.machine.os = os;
      s.repeats.limit = 20;
      s.repeats.repeats = s.repeats.repeats.map(r => ({...r, job_key:`${name}-${r.job_key}`}));
      return s;
    };
    await route.fulfill({json:{...snapshot, web:true, moves:[], servers:[make('vm-1', 'linux', '1.4.0'), make('vm-2', 'linux', '1.4.0'), make('vm-old', 'linux', '1.3.0'),
      make('win-a', 'windows', '1.4.0', {desktop_prepared:false}), make('win-b', 'windows', '1.4.0', {desktop_prepared:false}), make('win-c', 'windows', '1.4.0', {desktop_prepared:true})]}});
  });
  const linux = () => ({allowlist:['ghcr.io/acme/robot', '<img src=x>'], quick_scripts:true, remote_restart:null, desktop_view:null, desktop_prepared:null});
  const windows = ready => ({allowlist:['https://scripts.example.com/rpa/'], quick_scripts:true, remote_restart:true, desktop_view:false, desktop_prepared:ready});
  const has = {'vm-1':linux(), 'vm-2':linux(), 'win-a':windows(false), 'win-c':windows(true)};
  const asked = [];
  let inUse = false;
  await page.route('**/api/permissions', route => {
    const now = has[route.request().postDataJSON().name];
    route.fulfill({json:now ? {ok:true, status:200, answer:now} : {ok:false, status:404, answer:null, error:'null'}});
  });
  await page.route('**/api/permissions/set', route => {
    const {name, ...change} = route.request().postDataJSON(), now = has[name];
    asked.push([name, change]);
    const no = (status, answer, hint) => route.fulfill({json:{ok:false, status, answer, error:'no', hint}});
    if (change.add?.[0].includes('*')) return no(400, {code:'PERMISSION_INVALID'}, 'No star.');
    if (inUse && change.remove && !change.force) return no(409, {code:'PERMISSION_IN_USE', repeats:[{id:'zz', job_key:'Acme_notas', image:'x'}]});
    now.allowlist = now.allowlist.filter(e => !change.remove?.includes(e)).concat(change.add || []);
    for (const key of ['remote_restart', 'desktop_view']) if (key in change) now[key] = change[key];
    route.fulfill({json:{ok:true, status:200, answer:now}});
  });
  let refuse = true;
  const moved = [];
  await page.route('**/api/repeats/move', route => {
    moved.push(route.request().postDataJSON().to);
    if (refuse) { refuse = false; return route.fulfill({status:409, json:{ok:false, why:'NOT_ALLOWED', error:''}}); }
    route.fulfill({json:{ok:true}});
  });
  const yes = () => page.locator('dialog.ask button[type=submit]').click();
  const says = words => page.waitForFunction(w => new RegExp(w).test(document.querySelector('#permits-msg').textContent), words);
  const open = async name => {
    await page.locator(`#servers [data-select="${name}"]`).first().click();
    await page.locator(`#detail [data-permits="${name}"]`).click();
  };
  await page.goto(URL);
  const dialog = page.locator('#permits-dialog');
  await page.locator('#servers .server-card').nth(5).waitFor();
  await open('vm-1');
  await dialog.locator('[data-permit-out]').first().waitFor();
  assert.equal(await dialog.locator('img').count(), 0, 'an entry is text');
  assert.equal(await dialog.locator('#permits-machine').isHidden(), true, 'Linux has no restart nor desktop here');
  assert.deepEqual(await dialog.locator('[name=also]').evaluateAll(all => all.map(i => i.value)), ['vm-2'], 'the same system, and new enough');
  // Refused with why, and what was typed stays.
  const entry = dialog.locator('[name=entry]'), add = dialog.locator('#permits-add button');
  await entry.fill('ghcr.io/acme/*');
  await add.click();
  await says('No star');
  assert.equal(await entry.inputValue(), 'ghcr.io/acme/*');
  // On two servers with one click.
  await entry.fill(' ghcr.io/acme/new ');
  await dialog.locator('[name=also]').check();
  await fits('#permits-dialog');
  await shot('permits');
  await add.click();
  await says('2 ser');
  assert.deepEqual(asked.slice(-2), [['vm-1', {add:['ghcr.io/acme/new']}], ['vm-2', {add:['ghcr.io/acme/new']}]]);
  assert.equal(await dialog.locator('[data-permit-out]').count(), 3);
  // What a repeat runs leaves only when asked twice, and names it.
  inUse = true;
  await dialog.locator('[data-permit-out="ghcr.io/acme/robot"]').click();
  await yes();
  await page.locator('dialog.ask', {hasText:'Acme_notas'}).waitFor();
  await yes();
  await says('no longer|não está mais');
  assert.deepEqual(asked.at(-1), ['vm-1', {remove:['ghcr.io/acme/robot'], force:true}]);
  await dialog.locator('#permits-close').click();

  // Before 1.4.0: the command, as before.
  await open('vm-old');
  await dialog.locator('#permits-old-line').waitFor();
  assert.equal(await dialog.locator('#permits-now').isHidden(), true);
  await dialog.locator('#permits-close').click();

  // A Windows machine that never had a VNC server: its line, and who else.
  await open('win-a');
  await dialog.locator('#permits-vnc').waitFor();
  assert.equal(await dialog.locator('#permits-desktop').isHidden(), true);
  assert.match(await dialog.locator('#permits-line').inputValue(), /SHUTUP_AND_RUN_DESKTOP = "1"; irm https:/);
  assert.match(await dialog.locator('#permits-others').textContent(), /win-b/);
  await fits('#permits-dialog');
  await shot('permits-windows');
  await dialog.locator('#permits-restart').uncheck();
  await says('Saved|Salvo');
  assert.deepEqual(asked.at(-1), ['win-a', {remote_restart:false}]);
  await dialog.locator('#permits-close').click();
  // One that has: on only after asking.
  await open('win-c');
  await dialog.locator('#permits-desktop').waitFor();
  assert.equal(await dialog.locator('#permits-vnc').isHidden(), true);
  const before = asked.length;
  await dialog.locator('#permits-desktop').check();
  await page.locator('dialog.ask button:not([type=submit])').first().click();
  await page.waitForFunction(() => !document.querySelector('#permits-desktop').checked);
  assert.equal(asked.length, before);
  await dialog.locator('#permits-desktop').check();
  await yes();
  await says('Saved|Salvo');
  assert.deepEqual(asked.at(-1), ['win-c', {desktop_view:true}]);
  await dialog.locator('#permits-close').click();

  // A move the other server refuses for the image: let in there, and on.
  await page.locator('#servers [data-select="vm-1"]').first().click();
  await page.locator('#repeats-card [data-move-repeat]:not([disabled])').first().click();
  await page.locator('#move-to input[value="vm-2"]').check();
  await page.locator('#move-go').click();
  const let_in = page.locator('#move-prepare');
  await let_in.waitFor();
  await fits('#move-dialog');
  await shot('permits-move');
  await let_in.click();
  await page.locator('#move-dialog').waitFor({state:'hidden'});
  assert.deepEqual(moved, ['vm-2', 'vm-2']);
  const [there, change] = asked.at(-1);
  assert.equal(there, 'vm-2');
  assert(!/:[^/]*$|@/.test(change.add[0]), 'the repository, with no tag: ' + change.add[0]);

  // A new Windows server comes with its desktop.
  assert.equal(await page.locator('#ns-form [name=desktop]').evaluate(el => el.defaultChecked), true);
  assert.deepEqual(errors, []);
  await page.unrouteAll({behavior:'ignoreErrors'});
  await context.close();
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    await Promise.all(['en', 'pt'].flatMap(lang => [1440, 390].map(width => check(browser, lang, width))));
    console.log('permits: ok');
  } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exit(1); });
