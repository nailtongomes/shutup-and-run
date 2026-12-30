// The Scripts dialog of a Windows server (0.3.16), against the fixture's
// monitor: the servers' answers are made here, the saved command is really
// written by the monitor.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const URL = process.env.URL || 'http://127.0.0.1:18795/';

async function check(browser, lang, width) {
  const context = await browser.newContext({ viewport: { width, height: 900 }, reducedMotion: 'reduce' });
  await context.addInitScript(lang => localStorage.setItem('monitor.lang', lang), lang);
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({ url: route.request().url().replace(/&since=\w+/, '') });
    const snapshot = await response.json();
    for (const server of snapshot.servers) server.health.machine.os = 'windows';
    for (const server of snapshot.servers) Object.assign(server.health, { local_scripts: true, local_outputs: true, remote_restart: server.name === 'rpa-server' });
    await route.fulfill({ response, json: snapshot });
  });
  const list = [['close month.py', 812], ['rpa/<img src=x>.bat', 40], ['update.bat', 2048]].map(([name, bytes]) =>
    ({ image: 'local:' + name, name, bytes, modified_at: 1700000000, previous: name === 'update.bat',
      ...(name === 'update.bat' ? { last: { id: 'job-9', started_at: 1700000000, ended_at: 1700000060, exit_code: 2, reason: 'exited' } } : {}),
      ...(name === 'close month.py' ? { last: { id: 'job-8', started_at: 1700000000, ended_at: null, exit_code: null, reason: null } } : {}) }));
  await page.route('**/api/scripts', route => route.fulfill({ json: { ok: true, status: 200,
    answer: { folder: 'C:\\robos\\scripts', scripts: list, skipped: 1, truncated: false } } }));
  const pushes = [];
  let again = false;
  await page.route('**/api/push', route => {
    const body = route.request().postDataJSON();
    pushes.push(body);
    if (again) return route.fulfill({ json: { ok: true, sent: 0, asked: 1, accepted: 0, jobs: [], first_problem: { status: 409, reason: 'script_running', error: 'x', running: 'job-8' } } });
    route.fulfill({ json: body.name === 'office-box'
      ? { ok: true, sent: 1, asked: 1, accepted: 0, jobs: [], first_problem: { status: 409, reason: 'image_not_present', error: 'image not present' } }
      : { ok: true, sent: 1, asked: 1, accepted: 1, jobs: [{ id: 'job-1', job_key: 'k' }] } });
  });
  let reads = 0;
  await page.route('**/api/log', route => route.fulfill({ json: { ok: true, status: 200, answer: ++reads < 2 ? { id: 'job-1', status: 'running' }
    : { id: 'job-1', status: 'exited', reason: 'exited', exit_code: 3, logs: 'one\nlast <b>line</b>\n' } } }));

  await page.goto(URL);
  await page.locator('#servers [data-select="rpa-server"]').click();
  // Its system beside the name, and nothing of images or containers (0.4.2).
  assert.equal(await page.locator('#servers .server-card svg.system[aria-label="Windows"]').count(), 2);
  assert.equal(await page.locator('#server-heading svg.system[aria-label="Windows"]').count(), 1);
  assert.equal(await page.locator('[data-panel="tools-card"]').count(), 0);
  assert(await page.locator('#tools-card').isHidden());
  await page.locator('#server-filter').selectOption('linux');
  assert.equal(await page.locator('#servers .server-card:visible').count(), 0);
  await page.locator('#server-filter').selectOption('windows');
  assert.equal(await page.locator('#servers .server-card:visible').count(), 2);
  await page.locator('#server-filter').selectOption('all');
  await page.locator('[data-scripts]').click();
  const dialog = page.locator('#scripts-dialog');
  await dialog.locator('[data-script-run]').first().waitFor();
  assert.equal(await dialog.locator('[data-script-run]').count(), 3);
  assert.equal(await dialog.locator('img').count(), 0, 'a name is text');
  assert.match(await dialog.locator('#scripts-folder').textContent(), /C:\\robos\\scripts.*1 /);
  // Each one's newest run, a click from its log (0.4.1).
  assert.match(await dialog.locator('#scripts-list [data-log="job-9"].bad').textContent(), /exit 2|saída 2|código 2/);
  assert.match(await dialog.locator('#scripts-list [data-log="job-8"].warn').textContent(), /running|rodando/);
  assert.equal(await dialog.locator('#scripts-list [data-log]').count(), 2);
  // A download to two servers, one line each; then Undo, where one is kept.
  const asked = [];
  await page.route('**/api/scripts/*', route => {
    const body = route.request().postDataJSON();
    asked.push([route.request().url().split('/').pop(), body]);
    route.fulfill({ json: body.name === 'office-box' ? { ok: false, status: 409, error: 'a job is running it', hint: 'wait' }
      : { ok: true, status: 200, answer: { image: body.image || 'local:close month.py', changed: true, ...(body.image ? {} : { kept: 'close month.py.bak' }) } } });
  });
  await dialog.locator('#scripts-fetch summary').click();
  await dialog.locator('[name=url]').fill('https://scripts.example.com/rpa/new.py');
  await dialog.locator('[name=as]').fill('rpa\\new.py');
  await dialog.locator('#scripts-fetch-servers [value="office-box"]').check();
  await dialog.locator('#scripts-fetch-form [type=submit]').click();
  assert.match(await page.locator('dialog.ask').textContent(), /scripts\.example\.com/);
  assert.doesNotMatch(await page.locator('dialog.ask').textContent(), /encryption|criptografia|\.bak/);
  assert.equal(asked.length, 0);
  await page.locator('dialog.ask button[type=submit]').click();
  await dialog.locator('#scripts-results .ok').filter({ hasText: 'rpa/new.py' }).waitFor();
  await dialog.locator('#scripts-results .bad').filter({ hasText: 'a job is running it' }).waitFor();
  assert.deepEqual(asked.map(([, body]) => body.name).sort(), ['office-box', 'rpa-server']);
  assert.deepEqual(asked[0][1], { name: asked[0][1].name, url: 'https://scripts.example.com/rpa/new.py', image: 'local:rpa/new.py' });
  // Plain http is said before it is sent; a cancel sends nothing.
  await dialog.locator('[name=url]').fill('http://192.0.2.7/new.py');
  await dialog.locator('#scripts-fetch-form [type=submit]').click();
  assert.match(await page.locator('dialog.ask').textContent(), /encryption|criptografia/);
  await page.locator('dialog.ask button:not([type=submit])').first().click();
  assert.equal(asked.length, 2);
  // One that is there already: said, with the servers that have it (0.4.2).
  await dialog.locator('[name=url]').fill('https://scripts.example.com/rpa/close%20month.py?v=2');
  await dialog.locator('[name=as]').fill('');
  await dialog.locator('#scripts-fetch-form [type=submit]').click();
  await page.locator('dialog.ask').filter({ hasText: /close month\.py[^]*\.bak/ }).waitFor();
  assert.match(await page.locator('dialog.ask button[type=submit]').textContent(), /Replace|Substituir/);
  await page.locator('dialog.ask button[type=submit]').click();
  await dialog.locator('#scripts-results .ok').filter({ hasText: 'close month.py.bak' }).waitFor();
  assert.equal(asked.at(-1)[1].image, undefined);
  await dialog.locator('[data-script-replace="2"]').click();
  assert.equal(await dialog.locator('[name=as]').inputValue(), 'update.bat');
  assert.equal(await dialog.locator('[data-script-undo]').count(), 1);
  await dialog.locator('[data-script-undo]').click();
  const [undo] = await Promise.all([page.waitForRequest('**/api/scripts/undo'), page.locator('dialog.ask button[type=submit]').click()]);
  assert.deepEqual(undo.postDataJSON(), { name: 'rpa-server', image: 'local:update.bat' });
  // What its scripts left: listed when opened, one file at a time (0.4.1).
  await page.route('**/api/outputs', route => route.fulfill({ json: { ok: true, status: 200,
    answer: { folder: 'C:\\robos\\out', files: [{ name: 'fiscal/<b>x</b>.csv', bytes: 9, modified_at: 1700000000 }, { name: 'gone.csv', bytes: 1, modified_at: 1 }], skipped: 0, truncated: false } } }));
  await page.route('**/api/outputs/file', route => route.request().postDataJSON().file === 'gone.csv'
    ? route.fulfill({ json: { ok: false, status: 404, error: 'no such file', hint: 'open it again' } })
    : route.fulfill({ contentType: 'application/octet-stream', body: 'a;b\n1;2\n' }));
  await dialog.locator('#scripts-outputs summary').click();
  await dialog.locator('[data-output]').first().waitFor();
  assert.equal(await dialog.locator('#outputs-list b').count(), 0, 'a name is text');
  const [saving] = await Promise.all([page.waitForEvent('download'), dialog.locator('[data-output]').first().click()]);
  assert.match(saving.suggestedFilename(), /\.csv$/);
  await dialog.locator('#outputs-msg.ok').waitFor();
  await dialog.locator('[data-output="gone.csv"]').click();
  await dialog.locator('#outputs-msg.bad').filter({ hasText: 'open it again' }).waitFor();
  // Another folder: the line for that machine, never a request; remembered.
  await dialog.locator('#scripts-own summary').click();
  const path = dialog.locator('#scripts-own-path'), line = dialog.locator('#scripts-own-line');
  for (const bad of ['C:/', 'robos', 'C:/a"; calc', 'C:/a/$x', 'C:/a/../b']) {
    await path.fill(bad);
    assert.equal(await line.inputValue(), '', bad);
    assert(await dialog.locator('#scripts-own-copy').isDisabled(), bad);
  }
  await path.fill('d:/robôs/meus scripts/');
  assert.equal(await line.inputValue(), 'shutup-and-run config set local_scripts "d:\\robôs\\meus scripts" --apply');
  assert.equal(await page.evaluate(() => localStorage.getItem('monitor.scripts_folder')), 'd:\\robôs\\meus scripts');
  await dialog.locator('#scripts-search').fill('close');
  assert.equal(await dialog.locator('[data-script-run]').count(), 1);
  await dialog.locator('[data-script-run]').click();

  // Arguments as typed at a terminal; an open quote sends nothing.
  await dialog.locator('[name=args]').fill('--day "two words');
  await dialog.locator('#scripts-form [type=submit]').click();
  assert.match(await dialog.locator('#scripts-msg').textContent(), /quote|aspas/);
  await dialog.locator('[name=args]').fill(`--day "two words" 'say "hi"' C:\\a`);
  await dialog.locator('[name=minutes]').fill('5');
  assert.equal(await dialog.locator('#scripts-servers :checked').count(), 1, 'only the server it was opened on');
  await dialog.locator('#scripts-servers [value="office-box"]').check();
  await dialog.locator('#scripts-form [type=submit]').click();
  const ask = page.locator('dialog.ask');
  assert.match(await ask.textContent(), /close month\.py/);
  assert.equal(pushes.length, 0, 'nothing before the confirmation');
  await ask.locator('button[type=submit]').click();
  const row = dialog.locator('#scripts-results tr');
  const own = row.filter({ hasNot: page.getByText('office-box', { exact: true }) });
  await own.filter({ hasText: 'last <b>line</b>' }).waitFor();
  assert.match(await own.textContent(), /3 — last/);
  const texts = (await row.allTextContents()).join(' ');
  assert.match(texts, /not in that server|não está na pasta/);
  assert.deepEqual(pushes.map(p => p.name).sort(), ['office-box', 'rpa-server']);
  for (const push of pushes) {
    assert.equal(push.count, 1);
    assert.equal(push.alone, true, 'one at a time unless asked otherwise');
    assert.deepEqual(push.request, { image: 'local:close month.py', timeout_secs: 300,
      command: ['--day', 'two words', 'say "hi"', 'C:\\a'], job_key: 'close_month.py-{run}' });
  }

  // Already there: said, with the log of the one that runs. Then allowed.
  again = true;
  await dialog.locator('#scripts-form [type=submit]').click();
  await ask.locator('button[type=submit]').click();
  await row.nth(0).filter({ hasText: /already|já está/ }).waitFor();
  assert.equal(await row.nth(0).locator('[data-log="job-8"]').count(), 1);
  again = false;
  await dialog.locator('[name=overlap]').check();
  // Saved by name, with its note and servers, and read back the same.
  await dialog.locator('#scripts-save').click();
  assert.match(await dialog.locator('#scripts-msg').textContent(), /name|nome/);
  await dialog.locator('[name=name]').fill('Close the month ' + lang);
  await dialog.locator('[name=note]').fill('by the 5th');
  await dialog.locator('#scripts-save').click();
  await dialog.locator('#scripts-msg.ok').waitFor();
  await dialog.locator('#scripts-back').click();
  const saved = dialog.locator('#scripts-saved tr').filter({ hasText: 'Close the month ' + lang });
  assert.match(await saved.textContent(), /by the 5th/);
  assert(await page.evaluate(() => document.querySelector('#scripts-dialog').scrollWidth <= innerWidth), 'no sideways scroll');
  await saved.locator('[data-script-saved]').click();
  assert.equal(await dialog.locator('[name=args]').inputValue(), `--day "two words" "say "'"'"hi"'"' C:\\a`);
  assert.equal(await dialog.locator('[name=minutes]').inputValue(), '5');
  assert(await dialog.locator('[name=overlap]').isChecked());
  assert.equal(await dialog.locator('#scripts-servers :checked').count(), 2);
  // More options: the whole request, in the push form.
  await dialog.locator('#scripts-full').click();
  assert.equal(await dialog.evaluate(el => el.open), false);
  assert.match(await page.locator('#server-heading').textContent(), /RPA/, 'on the server it was opened on');
  assert.deepEqual(JSON.parse(await page.locator('#push-request').inputValue()).command, ['--day', 'two words', 'say "hi"', 'C:\\a']);

  await page.locator('[data-scripts]').click();
  await saved.locator('[data-script-delete]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await saved.waitFor({ state: 'detached' });
  await dialog.locator('#scripts-close').click();
  // The machine's restart: one question that says what is lost, then the list.
  await page.locator('[data-restart]').click();
  assert.match(await ask.textContent(), /unsaved work|não salvo/);
  // Its name is typed first (0.4.7).
  assert.equal(await ask.locator('button[type=submit]').isDisabled(), true);
  const typed = ask.locator('input[data-typed]');
  const wanted = await typed.getAttribute('data-typed');
  assert((await ask.locator('h2').textContent()).includes(wanted), 'the name it shows is the one it asks for');
  await typed.fill(wanted);
  let restart;
  await page.route('**/api/rollout', route => { restart = route.request().postDataJSON(); route.fulfill({ json: { ok: true, updates: [] } }); });
  await Promise.all([page.waitForResponse('**/api/rollout'), ask.locator('button[type=submit]').click()]);
  assert.deepEqual(restart, { names: ['rpa-server'], restart: true });
  assert.deepEqual(errors, []);
  await page.unrouteAll({behavior:'ignoreErrors'});
  await context.close();
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {});
  try {
    await Promise.all([check(browser, 'en', 1440), check(browser, 'pt', 390)]);
    console.log('scripts: ok');
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exit(1); });
