// The robots' folders of a server (1.1.0), in a real browser, in both
// languages, on a desktop and a phone. The server's answers are made here;
// the calls through the whole of both programs are tested in
// src/monitor/robot_files.rs.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const URL = process.env.URL, SHOTS = process.env.SHOTS;
const MIB = 1024 ** 2;

async function check(browser, lang, width) {
  const context = await browser.newContext({viewport:{width, height:900}, reducedMotion:'reduce', deviceScaleFactor: SHOTS ? 2 : 1});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  await page.addInitScript(l => { localStorage.setItem('monitor.lang', l); localStorage.setItem('monitor.selected', 'rpa-server'); }, lang);
  const shot = async name => SHOTS && page.screenshot({path:`${SHOTS}/${name}-${lang}-${width}.png`});
  const fits = async selector => assert(await page.locator(selector).evaluate(d => d.scrollWidth <= d.clientWidth + 1), selector + ' scrolls sideways');
  let on = false;
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({url:route.request().url().replace(/&since=\w+/, '')});
    const snapshot = await response.json();
    snapshot.web = true;
    for (const s of snapshot.servers) {
      s.health.version = '1.1.0';
      s.health.robot_files = on ? {used_bytes:950 * MIB, limit_bytes:1000 * MIB, robots:2, days:60} : null;
      for (const r of s.repeats?.repeats || []) r.files = true;
    }
    await route.fulfill({json:snapshot});
  });
  const at = 1700000000;
  const robots = [{name:'ACME-VM01-INVOICES-SR', files:3, bytes:900 * MIB, last_used_at:at, job:null},
    {name:'BETA-VM01-REPORTS-SR', files:1, bytes:50 * MIB, last_used_at:null, job:'job-1'}];
  // What a server from 1.8.0 on adds.
  let more = {};
  await page.route('**/api/files', route => route.fulfill({json:{ok:true, status:200, answer:
    {...more, folder:'/srv/shur-storage', used_bytes:950 * MIB, limit_bytes:1000 * MIB, days:60, reads_kept:false, shared:{files:0, bytes:0}, robots}}}));
  const asked = [];
  const inside = {'':[{name:'keep', folder:true, modified_at:at, bytes:null}, {name:'<img src=x>.pdf', folder:false, modified_at:at, bytes:2048}], keep:[]};
  await page.route('**/api/files/list', route => {
    const body = route.request().postDataJSON();
    asked.push(['list', body]);
    route.fulfill({json:{ok:true, status:200, answer:{entries:inside[body.path] || [], skipped:body.path ? 0 : 1, truncated:false}}});
  });
  await page.route('**/api/files/file', route => { asked.push(['file', route.request().postDataJSON()]); route.fulfill({contentType:'application/octet-stream', body:'data'}); });
  await page.route('**/api/files/delete', route => { asked.push(['delete', route.request().postDataJSON()]); route.fulfill({json:{ok:true, status:200, answer:{deleted:true, undo_days:more.undo_days}}}); });
  await page.route('**/api/files/zip', route => { asked.push(['zip', route.request().postDataJSON()]); route.fulfill({contentType:'application/octet-stream', body:'PK', headers:{'x-shur-missed':'2'}}); });
  await page.route('**/api/files/deleted', route => { asked.push(['deleted', route.request().postDataJSON()]); more.deleted = []; route.fulfill({json:{ok:true, status:200, answer:{restored:true}}}); });
  await page.route('**/api/files/put?*', route => {
    asked.push(['put', Object.fromEntries(new globalThis.URL(route.request().url()).searchParams), route.request().postData()]);
    route.fulfill({json:{ok:true, status:200, answer:{bytes:2}}});
  });
  // Its own setting: a server before 1.3.0 has no such route.
  let set = null;
  await page.route('**/api/files/settings', route => route.fulfill({json:set ? {ok:true, status:200, answer:set} : {ok:false, status:404, answer:null, error:'null'}}));
  await page.route('**/api/files/set', route => {
    const {name, ...rest} = route.request().postDataJSON();
    asked.push(['set', name, rest]);
    if (rest.max === '921600m') return route.fulfill({json:{ok:false, status:400, answer:{code:'FILES_SETTING_INVALID'}, error:'too much', hint:'Give them less.'}});
    set = {...set, ...rest};
    on = rest.on;
    route.fulfill({json:{ok:true, status:200, answer:set}});
  });
  // The web panel's links to one file, for a client.
  let links = [];
  const link = {id:'a1', server:'rpa-server', robot:'ACME-VM01-INVOICES-SR', path:'<img src=x>.pdf', made:at, until:at + 604800, downloads:3, taken:1, last:at + 60, state:'live'};
  await page.route('**/api/web/downloads', route => {
    if (route.request().method() === 'GET') return route.fulfill({json:{ok:true, links}});
    asked.push(['link', route.request().postDataJSON()]);
    links = [link];
    route.fulfill({json:{ok:true, id:'a1', link:'https://panel.example.com/d/' + 'f'.repeat(64), links}});
  });
  await page.route('**/api/web/downloads/end', route => { asked.push(['end', route.request().postDataJSON()]); links = []; route.fulfill({json:{ok:true, links}}); });
  const yes = () => page.locator('dialog.ask button[type=submit]').click();

  await page.goto(URL);
  const dialog = page.locator('#files-dialog');
  // Off: how to turn it on, and nothing asked.
  await page.locator('#detail [data-files]').first().click();
  assert.match(await dialog.locator('#files-off').textContent(), /robot_files true --apply/);
  await dialog.locator('#files-old').waitFor();
  assert.equal(await dialog.locator('#files-set').isHidden(), true);
  assert.equal(await page.locator('#push-files').isHidden(), true);
  await dialog.locator('[data-close]').last().click();
  // From 1.3.0 on it is turned on here, with no command to run.
  set = {on:false, max:'512m', days:60, folder:'/srv/shur-storage', used_bytes:null, limit_bytes:null, room_bytes:400 * 1024 * MIB};
  await page.locator('#detail [data-files]').first().click();
  await dialog.locator('#files-set').waitFor();
  assert.equal(await dialog.locator('#files-old').isHidden(), true);
  const form = dialog.locator('#files-set-form'), save = form.locator('button[type=submit]');
  assert.equal(await form.locator('[name=max]').inputValue(), '0.5');
  await form.locator('[name=on]').check();
  await form.locator('[name=max]').fill('900');
  await save.click();
  await page.waitForFunction(() => /Give them less/.test(document.querySelector('#files-msg').textContent));
  await form.locator('[name=max]').fill('100');
  await fits('#files-dialog');
  await shot('files-set');
  await save.click();
  await dialog.locator('[data-folder="0"]').waitFor();
  assert.deepEqual(asked.at(-1), ['set', 'rpa-server', {on:true, max:'102400m', days:60}]);
  assert.equal(await dialog.locator('#files-off').isHidden(), true);
  await form.locator('[name=unit]').selectOption('%');
  await form.locator('[name=days]').fill('0');
  await save.click();
  await page.waitForFunction(() => /Saved|Salvo/.test(document.querySelector('#files-msg').textContent));
  assert.deepEqual(asked.at(-1)[2], {on:true, max:'20%', days:0});
  // Off only after asking.
  await form.locator('[name=on]').uncheck();
  await save.click();
  await yes();
  await dialog.locator('[data-folder]').first().waitFor({state:'detached'});
  assert.equal(asked.at(-1)[2].on, false);
  on = set.on = true;
  await page.reload();
  // Near the limit is said on the server's card.
  await page.locator('#detail .warn [data-files]').waitFor();
  await page.locator('.server-actions [data-files]').click();
  await dialog.locator('[data-folder="1"]').waitFor();
  assert.match(await dialog.locator('#files-use').textContent(), /950 MiB.*1000 MiB|0\.9 GiB|950/);
  assert.equal(await dialog.locator('[data-folder]').count(), 3, 'the shared one and two robots');
  assert.equal(await dialog.locator('[data-folder-delete="1"]').isDisabled(), true, 'one that runs is left alone');
  await fits('#files-dialog');
  await shot('files');
  await dialog.locator('[data-folder="0"]').click();
  await dialog.locator('[data-entry-take]').waitFor();
  assert.deepEqual(asked.at(-1), ['list', {name:'rpa-server', robot:'ACME-VM01-INVOICES-SR', path:''}]);
  assert.equal(await dialog.locator('img').count(), 0, 'a name is text');
  await fits('#files-dialog');
  await shot('files-open');
  const [download] = await Promise.all([page.waitForEvent('download'), dialog.locator('[data-entry-take]').click()]);
  assert.match(download.suggestedFilename(), /\.pdf$/);
  assert.equal(asked.at(-1)[1].path, '<img src=x>.pdf');
  await dialog.locator('[data-entry-link]').click();
  assert.match(await dialog.locator('#files-link-lead').textContent(), /<img src=x>\.pdf/);
  await dialog.locator('#files-link [name=days]').fill('2');
  await dialog.locator('#files-link button[type=submit]').click();
  await dialog.locator('#files-link-out').waitFor();
  assert.deepEqual(asked.at(-1), ['link', {name:'rpa-server', robot:'ACME-VM01-INVOICES-SR', path:'<img src=x>.pdf', zip:false, downloads:3, days:2, password:null}]);
  assert.match(await dialog.locator('#files-link-url').inputValue(), /\/d\/f{64}$/);
  await fits('#files-dialog');
  await shot('files-link');
  // Down a folder and back up, to all of them.
  await dialog.locator('[data-entry-open]').click();
  await page.waitForFunction(() => /keep/.test(document.querySelector('#files-where').textContent) && !document.querySelector('#files-send').disabled);
  await dialog.locator('#files-send').setInputFiles([{name:'a.csv', mimeType:'text/csv', buffer:Buffer.from('ok')}]);
  await page.waitForFunction(() => /1$/.test(document.querySelector('#files-msg').textContent));
  const put = asked.find(([what]) => what === 'put');
  assert.deepEqual(put.slice(1), [{name:'rpa-server', robot:'ACME-VM01-INVOICES-SR', path:'keep/a.csv'}, 'ok']);
  await dialog.locator('#files-up').click();
  await dialog.locator('[data-entry-delete="1"]').click();
  // Nothing goes before the person says so.
  assert.equal(asked.filter(([what]) => what === 'delete').length, 0);
  await yes();
  await page.waitForFunction(() => /Deleted|Apagado/.test(document.querySelector('#files-msg').textContent));
  assert.deepEqual(asked.find(([what]) => what === 'delete')[1], {name:'rpa-server', robot:'ACME-VM01-INVOICES-SR', path:'<img src=x>.pdf'});
  // One already there is replaced only after asking.
  const puts = () => asked.filter(([what]) => what === 'put').length;
  await dialog.locator('#files-send:enabled').setInputFiles([{name:'<img src=x>.pdf', mimeType:'text/plain', buffer:Buffer.from('2')}]);
  await page.locator('dialog.ask button:not([type=submit])').first().click();
  assert.equal(puts(), 1);
  await dialog.locator('#files-up').click();
  // The links of this server, and one cancelled.
  await dialog.locator('[data-link-end]').waitFor();
  assert.match(await dialog.locator('#files-links').textContent(), /1 (of|de) 3/);
  await fits('#files-dialog');
  await shot('files-links');
  await dialog.locator('[data-link-end]').click();
  await yes();
  await dialog.locator('[data-link-end]').waitFor({state:'detached'});
  assert.deepEqual(asked.at(-1), ['end', {id:'a1'}]);
  // A robot's whole folder, and one that runs is read only.
  await dialog.locator('[data-folder-delete="0"]').click();
  assert.match(await page.locator('dialog.ask').textContent(), /ACME-VM01-INVOICES-SR/);
  assert.match(await page.locator('dialog.ask').textContent(), /There is no undo|Não dá para desfazer/);
  assert.equal(await dialog.locator('[data-folder-zip]').count(), 0, 'a server before 1.8.0 makes no zip');
  await yes();
  await page.waitForFunction(() => /Deleted|Apagado/.test(document.querySelector('#files-msg').textContent));
  assert.deepEqual(asked.filter(([what]) => what === 'delete').at(-1)[1], {name:'rpa-server', robot:'ACME-VM01-INVOICES-SR'});
  await dialog.locator('[data-folder="1"]').click();
  await dialog.locator('[data-entry-take]').waitFor();
  assert.equal(await dialog.locator('#files-send').isDisabled(), true);
  assert.equal(await dialog.locator('[data-entry-delete]:enabled').count(), 0);
  await dialog.locator('#files-up').click();
  await dialog.locator('[data-folder="-1"]').click();
  await dialog.locator('[data-entry-take]').waitFor();
  assert.deepEqual(asked.at(-1)[1], {name:'rpa-server', shared:true, path:''});
  assert.equal(await dialog.locator('[data-entry-link]').count(), 0, 'no link to the shared folder');
  // From 1.8.0 on: a zip, and what was deleted back for some days.
  more = {undo_days:7, deleted:[{id:'d1', robot:'ACME-VM01-INVOICES-SR', path:'<img src=x>/old', folder:true, deleted_at:at, until:at + 604800, files:4, bytes:MIB}]};
  await dialog.locator('#files-up').click();
  await dialog.locator('#files-gone').waitFor();
  assert.match(await dialog.locator('#files-folders').textContent(), /90%/, 'one robot has most of the limit');
  await dialog.locator('#files-gone summary').click();
  assert.match(await dialog.locator('#files-gone').textContent(), /<img src=x>\/old\//);
  assert.equal(await dialog.locator('img').count(), 0, 'a name is text');
  await fits('#files-dialog');
  await shot('files-gone');
  const [zip] = await Promise.all([page.waitForEvent('download'), dialog.locator('[data-folder-zip="0"]').click()]);
  assert.equal(zip.suggestedFilename(), 'ACME-VM01-INVOICES-SR.zip');
  assert.deepEqual(asked.at(-1), ['zip', {name:'rpa-server', robot:'ACME-VM01-INVOICES-SR', path:''}]);
  await page.waitForFunction(() => /2 (items|itens)/.test(document.querySelector('#files-msg').textContent));
  // The whole folder as a zip, behind a password (1.9.0).
  await dialog.locator('[data-folder="0"]').click();
  await dialog.locator('[data-zip-link]').click();
  await fits('#files-dialog');
  assert.equal(await dialog.locator('#files-link-out').isVisible(), false);
  await dialog.locator('#files-link [name=password]').fill('example-pass');
  await dialog.locator('#files-link button[type=submit]').click();
  await dialog.locator('#files-link-out').waitFor();
  assert.deepEqual(asked.at(-1), ['link', {name:'rpa-server', robot:'ACME-VM01-INVOICES-SR', path:'', zip:true, downloads:3, days:2, password:'example-pass'}]);
  assert.equal(await dialog.locator('#files-link [name=password]').inputValue(), '');
  await dialog.locator('#files-up').click();
  await dialog.locator('[data-folder-delete="0"]').click();
  assert.match(await page.locator('dialog.ask').textContent(), /7 (days you can restore|dias dá para restaurar)/);
  await yes();
  await page.waitForFunction(() => /7 (days|dias)/.test(document.querySelector('#files-msg').textContent));
  await dialog.locator('[data-back="d1"]').click();
  await dialog.locator('#files-gone').waitFor({state:'hidden'});
  assert.deepEqual(asked.at(-1), ['deleted', {name:'rpa-server', id:'d1', back:true}]);
  await dialog.locator('[data-close]').last().click();

  // Its repeat moves with its files, for good and never as a test.
  await page.locator('#repeats-card [data-move-repeat]').first().click();
  assert.match(await page.locator('#move-note').textContent(), /50 MiB/);
  assert.equal(await page.locator('#move-form [value=test]').isDisabled(), true);
  assert.equal(await page.locator('#move-form [value=move]').isChecked(), true);
  assert.equal(await page.locator('#move-go').isEnabled(), true);
  await fits('#move-dialog');
  await page.locator('#move-dialog [data-close]').last().click();
  // The push form adds the field and the robot's name to fill
  // (a phone has the short form only).
  if (width > 600) {
    await page.locator('[data-push-server]').first().click();
    await page.locator('#push-files').click();
    let request = JSON.parse(await page.locator('#push-request').inputValue());
    assert.equal(request.files, true);
    assert('COMPUTERNAME' in request.env);
    await page.locator('#push-files').click();
    request = JSON.parse(await page.locator('#push-request').inputValue());
    assert.equal('files' in request, false);
  }
  assert.deepEqual(errors, []);
  await page.unrouteAll({behavior:'ignoreErrors'});
  await context.close();
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    await Promise.all(['en', 'pt'].flatMap(lang => [390, 1440].map(width => check(browser, lang, width))));
    console.log('files: ok');
  } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exit(1); });
