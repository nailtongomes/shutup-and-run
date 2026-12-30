// What a mistake does and how it is taken back (0.4.7), in a real browser, in
// both languages, on a desktop and a phone: a server is removed only after its
// name is typed, and Recover brings it back with its token; a repeat stopped
// from here comes back to the push form; the access log says what was done.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {URL, CREDENTIAL, SHOTS} = process.env;

async function check(browser, lang, width) {
  const context = await browser.newContext({viewport:{width, height:900}, reducedMotion:'reduce'});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  await page.addInitScript(l => { localStorage.setItem('monitor.lang', l); localStorage.setItem('monitor.selected', 'office-box'); }, lang);
  await page.goto(URL + '/login');
  assert.equal(await page.evaluate(c => fetch('/api/web/login', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({credential:c})}).then(r => r.status), CREDENTIAL), 200);
  const shot = async name => SHOTS && page.screenshot({path:`${SHOTS}/${name}-${lang}-${width}.png`});
  const names = () => page.evaluate(() => fetch('/api/state').then(r => r.json()).then(s => s.servers.map(x => x.name).sort()));
  const ok = page.locator('dialog.ask button[type=submit]');
  const typed = page.locator('dialog.ask input[data-typed]');
  const fits = async selector => assert(await page.locator(selector).evaluate(d => d.scrollWidth <= d.clientWidth + 1), selector + ' scrolls sideways');
  // The scene keeps a stopped repeat on its list, so the server's answers are made here.
  let gone = null, pushes = 0;
  const kept = {ok:true, name:'acme_daily', at:1700000000, request:{image:'ghcr.io/example/robot:1', job_key:'acme_daily', repeat:{after_secs:300}, env:{PASSWORD:'{{kv.PORTAL}}'}},
    count:1, required_env:{}, whole:true, edited:false};
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({url:route.request().url().replace(/&since=\w+/, '')});
    const snapshot = await response.json();
    const s = snapshot.servers.find(x => x.name === 'rpa-server');
    if (gone && s?.repeats) {
      s.repeats.repeats = s.repeats.repeats.filter(r => r.id !== gone);
      s.stopped_repeats = [{id:gone, name:'acme_daily', at:snapshot.now, whole:true}];
    }
    await route.fulfill({json:snapshot});
  });
  await page.route('**/api/repeats/stop', route => { gone = route.request().postDataJSON().id; return route.fulfill({json:{ok:true, job:{job_stopped:true}}}); });
  await page.route('**/api/repeats/check', route => route.fulfill({json:{ok:true, repeat_removed:true, job_ended:true}}));
  await page.route('**/api/repeats/stopped', route => route.fulfill({json:kept}));
  await page.route('**/api/push', route => { pushes++; return route.fulfill({json:{ok:true, jobs:[]}}); });

  await page.goto(URL + '/');
  await page.locator('#detail [data-remove]').click();
  assert.equal(await ok.isDisabled(), true);
  await typed.fill('rpa-server');
  assert.equal(await ok.isDisabled(), true, 'another name does not do');
  await typed.press('Enter');
  assert.deepEqual(await names(), ['office-box', 'rpa-server'], 'nor does Enter');
  await fits('dialog.ask');
  await shot('remove');
  await typed.fill(' Office-Box ');
  await ok.click();
  await page.waitForFunction(() => !document.querySelector('#servers [data-select="office-box"]'));
  assert.deepEqual(await names(), ['rpa-server']);

  await page.locator('#more-menu > summary').click();
  await page.locator('#recover').click();
  const row = page.locator('#recover-list li').first();
  await row.waitFor();
  assert.match(await row.textContent(), /\+ office-box/);
  await fits('#recover-dialog');
  await shot('recover');
  await row.locator('[data-recover]').click();
  await page.locator('#restore-go:enabled').waitFor();
  assert.match(await page.locator('#restore-plan').textContent(), /\+ office-box/);
  assert.doesNotMatch(await page.locator('#restore-plan').textContent(), /rpa-server/, 'what does not change is not said to');
  assert.equal(await page.locator('#restore-form [name=mode][value=merge]').isChecked(), true, 'a copy joins what is here');
  await fits('#restore-dialog');
  await shot('restore');
  await page.locator('#restore-go').click();
  await page.locator('#servers [data-select="office-box"]').first().waitFor();
  assert.deepEqual(await names(), ['office-box', 'rpa-server']);
  // With its token: it answers again.
  await page.waitForFunction(() => fetch('/api/state').then(r => r.json()).then(s => !!s.servers.find(x => x.name === 'office-box').health));

  // A repeat stopped, and its request back in the push form: nothing is sent.
  await page.locator('#servers [data-select="rpa-server"]').first().click();
  const stop = page.locator('[data-stop-repeat]').first();
  await stop.click();
  assert.match(await page.locator('dialog.ask').textContent(), /There is no way back from here|Daqui não tem volta/);
  await typed.fill(await typed.getAttribute('data-typed'));
  await shot('stop');
  await ok.click();
  await page.locator('#stopped-repeats > summary').click();
  await page.locator('[data-again]').click();
  await page.waitForFunction(() => /acme_daily/.test(document.getElementById('push-request').value));
  assert.deepEqual(JSON.parse(await page.locator('#push-request').inputValue()), kept.request);
  assert.match(await page.locator('#tpl-note').textContent(), /acme_daily/);
  assert.equal(pushes, 0);
  await shot('again');

  await page.goto(URL + '/web');
  const line = page.locator('#access tr', {hasText:/Removed a server|Removeu um servidor/}).first();
  await line.waitFor();
  assert.match(await line.textContent(), /office-box/);
  await line.scrollIntoViewIfNeeded();
  await shot('access');
  assert.deepEqual(errors, []);
  await page.unrouteAll({behavior:'ignoreErrors'});
  await context.close();
  console.log(`PASS: ${lang} ${width}: a mistake and its way back`);
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    for (const lang of ['en', 'pt']) for (const width of [1440, 390]) await check(browser, lang, width);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
