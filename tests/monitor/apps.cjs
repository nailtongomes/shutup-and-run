// The page Micro apps in a real browser, over a real server and a real
// container: `tests/monitor/apps.py` starts them.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {PANEL, HOST, CREDENTIAL, IMAGE, SHOTS} = process.env;

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  const context = await browser.newContext({viewport:{width:1100, height:1000}, reducedMotion:'reduce', deviceScaleFactor: SHOTS ? 2 : 1, acceptDownloads:true});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await page.addInitScript(l => { if (!localStorage.getItem('monitor.lang')) localStorage.setItem('monitor.lang', l); }, 'pt');
  const shot = async name => SHOTS && page.screenshot({path:`${SHOTS}/${name}.png`, fullPage:true});
  const card = name => page.locator(`.app[data-name="${name}"]`);
  const state = (name, words) => page.waitForFunction(([n, w]) => new RegExp(w).test(document.querySelector(`.app[data-name="${n}"] .row span`)?.textContent || ''), [name, words], {timeout:60000});
  const yes = () => page.locator('dialog.ask button[type=submit]').click();

  await page.goto(PANEL + '/apps');
  await page.waitForURL(/\/login\?to=\/apps/);
  await page.locator('#credential').fill(CREDENTIAL);
  await page.locator('#enter').click();
  await page.waitForURL(PANEL + '/apps');

  // The address, once; never the panel's own.
  const host = page.locator('#host');
  await host.fill(new URL(PANEL).host);
  await page.locator('#host-form button').click();
  await page.locator('.toast.bad').waitFor();
  await host.fill('http://' + HOST + '/');
  await page.locator('#host-form button').click();
  await page.waitForFunction(h => document.querySelector('#address-now').textContent === h, HOST);

  await page.locator('#accounts summary').click();
  await page.locator('#account-form [name=name]').fill('Acme');
  await page.locator('#account-form [name=key]').fill('example-github-key');
  await page.locator('#account-form button').click();
  await page.locator('#accounts-list [data-account=acme]').waitFor();
  assert.match(await page.locator('#accounts-list').textContent(), /com chave/);
  assert(!(await page.content()).includes('example-github-key'), 'a key is not read back');
  await shot('apps-accounts');

  // A new app, whose image the server does not know yet.
  await page.waitForFunction(() => !document.querySelector('#new').disabled, null, {timeout:40000});
  await page.locator('#new').click();
  const form = page.locator('#app-form');
  await form.locator('[name=name]').fill('pdf');
  assert.equal(await page.locator('#f-link').textContent(), HOST + '/pdf');
  // Python code from GitHub is what it opens with; an account and its key.
  assert.equal(await form.locator('[name=image]').isVisible(), false);
  await form.locator('[name=repo]').fill('not a repository');
  await form.locator('[name=user]').fill('acme');
  await form.locator('[name=password]').fill('example-pass-1');
  await page.locator('#app-ok').click();
  await page.waitForFunction(() => /acme\/pdf/.test(document.querySelector('#app-flash').textContent));
  await shot('apps-new-code');
  await form.locator('[name=from][value=image]').check();
  assert.equal(await form.locator('[name=repo]').isVisible(), false);
  await form.locator('[name=image]').fill(IMAGE);
  await form.locator('[name=user]').fill('acme');
  await form.locator('[name=password]').fill('example-pass-1');
  await form.locator('[name=env]').fill('no value');
  await page.locator('#app-ok').click();
  assert.match(await page.locator('#app-flash').textContent(), /no value/);
  await form.locator('[name=env]').fill('GREETING=example=1\nOTHER=2');
  await form.locator('summary').click();
  await form.locator('[name=memory]').fill('64');
  await shot('apps-new');
  await page.locator('#app-ok').click();
  await page.locator('dialog.ask').waitFor();
  assert.match(await page.locator('dialog.ask').textContent(), /shur-apps-page/);
  await yes();
  await state('pdf', '^no ar$');
  assert(!(await page.content()).includes('example=1'), 'a value is not read back');

  // Its address: a login of its own, and its files under its path.
  const link = await card('pdf').locator('a').getAttribute('href');
  assert.equal(link, `http://${HOST}/pdf/`);
  // Not the browser: only it knows that *.localhost is this machine.
  const stranger = path => new Promise((done, failed) => require('node:http').get(
    {host:'127.0.0.1', port:HOST.split(':')[1], path, headers:{host:HOST}}, r => { r.resume(); done(r.statusCode); }).on('error', failed));
  assert.equal(await stranger('/pdf/'), 401);
  assert.equal(await stranger('/login'), 404);
  const guest = await browser.newContext({httpCredentials:{username:'acme', password:'example-pass-1'}});
  const seen = await guest.newPage();
  await seen.goto(`http://${HOST}/pdf`);
  assert.equal(await seen.locator('h1').textContent(), 'version 1');
  assert.equal(await seen.locator('h1').evaluate(h => getComputedStyle(h).color), 'rgb(1, 2, 3)', 'its /style.css is found');

  await card('pdf').locator('[data-act=log]').click();
  await page.waitForFunction(() => /asked \/style.css/.test(document.querySelector('#log-text').textContent));
  await page.locator('#log-dialog .actions [data-close]').click();

  // A version that falls: said, with its log, and the one before is on.
  const change = async line => {
    await card('pdf').locator('[data-act=change]').click();
    assert.equal(await form.locator('[name=name]').isVisible(), false);
    await form.locator('[name=env]').fill(line);
    await page.locator('#app-ok').click();
    await page.locator('#app-dialog').waitFor({state:'hidden'});
  };
  await change('VERSION=bad');
  await card('pdf').locator('.flash.warn').waitFor({timeout:60000});
  assert.match(await card('pdf').locator('.flash').textContent(), /no KEY was given/);
  await shot('apps-kept');
  await seen.reload();
  assert.equal(await seen.locator('h1').textContent(), 'version 1');
  await change('VERSION=2');
  await card('pdf').locator('.flash').waitFor({state:'detached', timeout:60000});
  await state('pdf', '^no ar$');
  await seen.reload();
  assert.equal(await seen.locator('h1').textContent(), 'version 2');

  // Back to the version before, which says that the data stays; and forward.
  for (const version of ['version 1', 'version 2']) {
    await card('pdf').locator('[data-act=back]').click();
    const said = await page.locator('dialog.ask').textContent();
    assert.match(said, /dados ficam como estão/);
    assert.match(said, /variáveis de ambiente/);
    if (version === 'version 1') await shot('apps-back');
    await yes();
    for (let i = 0; i < 100; i++) {
      await seen.reload();
      if (await seen.locator('h1').count() && await seen.locator('h1').textContent() === version) break;
      await seen.waitForTimeout(200);
    }
    assert.equal(await seen.locator('h1').textContent(), version);
    await state('pdf', '^no ar$');
  }
  await page.waitForFunction(() => /último acesso há 1 min/.test(document.querySelector('.app[data-name="pdf"]').textContent), null, {timeout:40000});

  // Open to anyone only when asked twice.
  await card('pdf').locator('[data-act=access]').click();
  await page.locator('#access-form [value=open]').check();
  await page.locator('#access-form button[type=submit]').click();
  await yes();
  await page.locator('#access-dialog').waitFor({state:'hidden'});
  assert.equal(await stranger('/pdf/'), 200);

  const coming = page.waitForEvent('download');
  await card('pdf').locator('[data-act=data]').click();
  await yes();
  assert.equal((await coming).suggestedFilename(), 'pdf.zip');

  // Its limits, seen and changed with no new start.
  await card('pdf').locator('[data-act=access]').click();
  assert.equal(await page.locator('#access-form [name=at_once]').inputValue(), '64');
  await page.locator('#access-form [name=at_once]').fill('8');
  await page.locator('#access-form button[type=submit]').click();
  await page.locator('#access-dialog').waitFor({state:'hidden'});
  await card('pdf').locator('[data-act=change]').click();
  if (!await form.locator('[name=disk_max]').isVisible()) await form.locator('summary').click();
  assert.equal(await form.locator('[name=disk_max]').inputValue(), '2048');
  await form.locator('[name=disk_max]').fill('512');
  await page.locator('#app-ok').click();
  await page.locator('#app-dialog').waitFor({state:'hidden'});
  await page.waitForFunction(() => /fora de \/data .* 512/.test(document.querySelector('.app[data-name="pdf"]').textContent), null, {timeout:60000});

  // Code that GitHub has a newer commit of, and one started again by itself.
  const answer = async route => {
    const said = await (await route.fetch()).json();
    for (const app of said.apps) Object.assign(app, {code:{from:'github.com/acme/pdf', commit:'a'.repeat(40)}, revived_at:Date.now() / 1000 - 600});
    await route.fulfill({json:said});
  };
  await page.route('**/api/web/apps', answer);
  await page.route('**/api/web/apps/newer?*', route => route.fulfill({json:{ok:true, commits:{'github.com/acme/pdf':'b'.repeat(40)}}}));
  await page.reload();
  await page.waitForFunction(() => /código mais novo no GitHub/.test(document.querySelector('.app[data-name="pdf"]')?.textContent || ''));
  assert.match(await card('pdf').textContent(), /reiniciado sozinho há 10 min/);
  await shot('apps-newer');

  await page.setViewportSize({width:390, height:844});
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'the phone scrolls sideways');
  await shot('apps-phone');
  await page.unrouteAll({behavior:'ignoreErrors'});
  await page.reload();
  await card('pdf').waitFor();
  await page.setViewportSize({width:1100, height:1000});

  await card('pdf').locator('[data-act=stop]').click();
  await yes();
  await state('pdf', '^parado$');
  assert.equal(await stranger('/pdf/'), 503);
  await card('pdf').locator('[data-act=start]').click();
  await state('pdf', '^no ar$');
  await card('pdf').locator('[data-act=remove]').click();
  await page.locator('dialog.ask input').fill('pdf');
  await yes();
  await card('pdf').waitFor({state:'detached', timeout:60000});
  assert.equal(await stranger('/pdf/'), 404);

  // Removed, it is one press from being back: with its data, on as it was,
  // and with no address until it is said who may enter.
  const removed = page.locator('#removed');
  await removed.waitFor({timeout:60000});
  await removed.locator('summary').click();
  await shot('apps-removed');
  await removed.locator('[data-act=restore]').click();
  await page.locator('#access-dialog').waitFor();
  assert.equal(await stranger('/pdf/'), 404);
  await page.locator('#access-form [value=open]').check();
  await page.locator('#access-form button[type=submit]').click();
  await yes();
  await state('pdf', '^no ar$');
  assert.equal(await stranger('/pdf/'), 200);
  await card('pdf').locator('[data-act=remove]').click();
  await page.locator('dialog.ask input').fill('pdf');
  await yes();
  await card('pdf').waitFor({state:'detached', timeout:60000});
  await removed.waitFor();
  if (!await removed.evaluate(d => d.open)) await removed.locator('summary').click();
  await removed.locator('[data-act=end]').click();
  await page.locator('dialog.ask input').fill('pdf');
  await yes();
  await removed.waitFor({state:'hidden'});

  // How to set the proxy is one press away.
  assert.equal(await page.locator('a[href="/guides#apps-proxy"]').count(), 1);

  // The panel's first page leads here.
  await page.goto(PANEL + '/');
  assert.equal(await page.locator('#apps-link').textContent(), 'Micro apps');
  assert.deepEqual(errors, []);
  await browser.close();
})().catch(e => { console.error(e); process.exit(1); });
