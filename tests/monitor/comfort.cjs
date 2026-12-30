// What saves a step or brings the panel back (0.4.8), in a real browser, in
// both languages, on a desktop and a phone: the sign-in returns to the page
// asked for, a pause that ends by itself, one Edit for a repeat, the push form
// through a reload without its secrets, the notices, and the access log.
const assert = require('node:assert/strict');
const http = require('node:http');
const {chromium} = require('playwright');
const {URL, CREDENTIAL, SHOTS} = process.env;

async function check(browser, lang, width, sink) {
  const context = await browser.newContext({viewport:{width, height:900}, reducedMotion:'reduce'});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await page.addInitScript(l => { localStorage.setItem('monitor.lang', l); if (!localStorage.getItem('monitor.selected')) localStorage.setItem('monitor.selected', 'rpa-server'); }, lang);
  const shot = async name => SHOTS && page.screenshot({path:`${SHOTS}/${name}-${lang}-${width}.png`});
  const fits = async selector => assert(await page.locator(selector).evaluate(d => d.scrollWidth <= d.clientWidth + 1), selector + ' scrolls sideways');
  const ok = page.locator('dialog.ask button[type=submit]');
  const signIn = async () => { await page.locator('#credential').fill(CREDENTIAL); await page.locator('#login button[type=submit], #login button').first().click(); };

  await page.goto(URL + '/web');
  assert.equal(new globalThis.URL(page.url()).pathname, '/login');
  await shot('login');
  await signIn();
  await page.waitForURL(URL + '/web');
  // Never to another site.
  for (const to of ['//example.com/', 'https://example.com/', '/\\example.com', '/api/state']) {
    await page.goto(URL + '/login?to=' + encodeURIComponent(to));
    if (new globalThis.URL(page.url()).pathname === '/login') await signIn();
    await page.waitForURL(URL + '/');
  }

  let paused = null, repeatEdit = null, revision = 4;
  let scene = () => ({recovered:[], snapshot:{at:null, due:false}, latest:null});
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({url:route.request().url().replace(/&since=\w+/, '')});
    const state = await response.json();
    const s = state.servers.find(x => x.name === 'rpa-server');
    Object.assign(s.health, {draining:!!paused, draining_since:paused ? state.now : null, draining_until:paused?.for_secs ? state.now + paused.for_secs : null});
    if (paused) s.health.status = 'draining';
    await route.fulfill({json:{...state, ...scene(state)}});
  });
  await page.route('**/api/drain', route => { const body = route.request().postDataJSON(); paused = body.draining ? body : null; return route.fulfill({json:{ok:true, answer:{draining:body.draining}}}); });
  await page.route('**/api/automations/manage', route => {
    const body = route.request().postDataJSON();
    if (body.edit) { repeatEdit = body.edit; revision++; return route.fulfill({json:{ok:true, data:{id:body.id, revision}}}); }
    return route.fulfill({json:{ok:true, data:{id:body.id, revision, paused:false, definition:{schema_version:1, image:'alpine', repeat:{after_secs:300}, required_env:[]}, history:{runs_24h:5, recent:[]}}}});
  });
  await page.goto(URL + '/');

  // A pause that ends by itself.
  await page.locator('#server-box .server-actions [data-drain="true"]').click();
  assert.equal(await page.locator('dialog.ask [name=choice]').count(), 4);
  await page.locator('dialog.ask [name=choice][value="14400"]').check();
  await fits('dialog.ask');
  await shot('pause');
  await ok.click();
  await page.locator('#server-box .server-actions [data-drain="false"]').waitFor();
  assert.deepEqual([paused.draining, paused.for_secs], [true, 14400]);
  assert.match(await page.locator('#servers').textContent(), /(until|até) .*\d{1,2}:\d{2}/);
  await page.locator('#server-box .server-actions [data-drain="false"]').click();
  assert.equal(await page.locator('dialog.ask [name=choice]').count(), 0);
  await ok.click();
  await page.locator('#server-box .server-actions [data-drain="true"]').waitFor();
  assert.equal(paused, null);

  // One Edit, with its two halves, and Pause in the row.
  const row = page.locator('[data-repeat-row]').filter({has:page.locator('[data-manage]')}).first();
  assert.equal(await row.locator('[data-edit-repeat]').count(), 0);
  await row.locator('[data-manage]').click();
  await page.locator('#auto-save').waitFor();
  await fits('#automation-dialog');
  await shot('edit-when');
  await page.locator('#auto-env').click();
  await page.locator('#repeat-env-dialog[open]').waitFor();
  await fits('#repeat-env-dialog');
  await shot('edit-what');
  await page.locator('#env-auto').click();
  await page.locator('#automation-dialog[open]').waitFor();
  await page.keyboard.press('Escape');
  await row.locator('[data-pause-repeat]').click();
  await ok.click();
  await page.waitForFunction(() => !document.querySelector('dialog.ask'));
  await page.waitForTimeout(300);
  assert.equal(repeatEdit.paused, true);
  assert.equal(repeatEdit.revision, 4);
  assert(repeatEdit.until > Date.now() / 1000 + 3000, 'an hour, the first choice');

  // The push form through a reload.
  await page.locator('#push-card').evaluate(d => { d.open = true; });
  // A phone does not show the request: its value is set as a template's is.
  const request = value => page.locator('#push-request').evaluate((el, v) => { el.value = v; }, value);
  await request(JSON.stringify({image:'ghcr.io/example/robot:1', callback_url:'https://n8n.example.com/webhook/abc',
    env:{QUEUE:'north', PORTAL_PASSWORD:'plain-secret-value', API_KEY:'{{kv.PORTAL}}'}}));
  await page.reload();
  await page.waitForFunction(() => document.getElementById('push-request').value.includes('robot:1'));
  const back = JSON.parse(await page.locator('#push-request').inputValue());
  assert.deepEqual(back, {image:'ghcr.io/example/robot:1', env:{QUEUE:'north', PORTAL_PASSWORD:'', API_KEY:'{{kv.PORTAL}}'}});
  assert.match(await page.locator('#tpl-note').textContent(), /PORTAL_PASSWORD, callback_url/);
  await shot('draft');
  assert(!(await page.evaluate(() => JSON.stringify({...sessionStorage, ...localStorage}))).includes('plain-secret-value'));
  await request('{}');

  // What it says once, and the update's command.
  const damaged = Math.round(Date.now() / 1000) - 60;
  scene = state => ({recovered:[{file:'monitor.json', at:damaged, copy_at:damaged - 7200}], snapshot:{at:state.now - 20 * 86400, due:true}, latest:'99.0.0'});
  await page.reload();
  await page.locator('#notices [data-seen]').first().waitFor();
  assert.equal(await page.locator('#notices p').count(), 3);
  assert.equal(await page.locator('#no-alerts a').getAttribute('href'), '/web#alerts-card');
  assert.match(await page.locator('#notices').textContent(), /20 d/);
  assert.match(await page.locator('#monitor-update code').textContent(), /shutup-and-run-monitor:99\.0\.0/);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'the page scrolls sideways');
  await shot('notices');
  while (await page.locator('#notices [data-seen]').count()) await page.locator('#notices [data-seen]').first().click();
  await page.reload();
  await page.locator('#monitor-update code').waitFor();
  assert.equal(await page.locator('#notices p').count(), 1, 'said once, but that nothing leaves the panel');

  // Notices to an address of the owner's, and what the log keeps of it.
  await page.goto(URL + '/web');
  await page.locator('#alerts-url').fill(sink.url);
  await page.locator('#alerts-save').click();
  await page.waitForFunction(() => document.querySelector('#alerts-state.ok'));
  for (let i = 0; i < 50 && !sink.got.length; i++) await page.waitForTimeout(100);
  assert.deepEqual([sink.got[0].event, sink.got[0].kind], ['test', 'test']);
  assert(!(await page.locator('body').innerHTML()).includes('hook-secret'));
  await page.locator('#alerts-card').scrollIntoViewIfNeeded();
  await shot('alerts');
  await page.goto(URL + '/');
  await page.locator('#servers [data-select]').first().waitFor();
  assert.equal(await page.locator('#no-alerts').count(), 0, 'an address is saved');
  await page.goto(URL + '/web');
  await page.locator('#alerts-off').click();
  await ok.click();
  await page.locator('#alerts-off').waitFor({state:'hidden'});

  await page.locator('#access tbody tr').first().waitFor();
  const all = await page.locator('#access tbody tr').count();
  await page.locator('#access-actions').check();
  await page.waitForFunction(n => document.querySelectorAll('#access tbody tr').length < n, all);
  assert(await page.locator('#access tbody tr').count() > 0);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'the page scrolls sideways');
  if (width < 600) await fits('#access .table-wrap');
  await page.locator('#access').scrollIntoViewIfNeeded();
  await shot('access');
  assert.deepEqual(errors, []);
  sink.got.length = 0;
  await page.unrouteAll({behavior:'ignoreErrors'});
  await context.close();
}

(async () => {
  const sink = {got:[]};
  const server = http.createServer((q, r) => { let b = ''; q.on('data', d => b += d).on('end', () => { sink.got.push(JSON.parse(b)); r.end('ok'); }); });
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  sink.url = `http://127.0.0.1:${server.address().port}/webhook/hook-secret`;
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    for (const [lang, width] of [['en', 1280], ['pt', 390]]) await check(browser, lang, width, sink);
    console.log('comfort: ok');
  } finally { await browser.close(); server.close(); }
})().catch(e => { console.error(e); process.exit(1); });
