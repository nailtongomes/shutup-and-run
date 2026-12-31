// Files shared by a link and received by one (1.9.0), in a real browser over
// a real server: `tests/monitor/apps.py` starts them.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const {chromium} = require('playwright');
const {PANEL, CREDENTIAL, SHOTS} = process.env;

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  const errors = [];
  const person = async () => {
    const context = await browser.newContext({viewport:{width:1100, height:900}, reducedMotion:'reduce', deviceScaleFactor: SHOTS ? 2 : 1, acceptDownloads:true});
    await context.addInitScript(() => localStorage.setItem('monitor.lang', 'pt'));
    const page = await context.newPage();
    page.on('pageerror', e => errors.push(String(e)));
    return page;
  };
  const page = await person();
  const shot = async (name, of = page) => SHOTS && of.screenshot({path:`${SHOTS}/${name}.png`, fullPage:true});
  const text = async (file) => fs.readFileSync(await file.path(), 'utf8');
  const flash = (of, words) => of.waitForFunction(w => new RegExp(w).test(document.querySelector('#flash').textContent), words);

  await page.goto(PANEL + '/share');
  await page.waitForURL(/\/login\?to=\/share/);
  await page.locator('#credential').fill(CREDENTIAL);
  await page.locator('#enter').click();
  await page.waitForURL(PANEL + '/share');

  // Sent, with a password; the link is said once.
  const form = page.locator('#send-form');
  await page.waitForFunction(() => !document.querySelector('#send-form button').disabled && document.querySelector('#send-form [name=server]').options.length > 1, null, {timeout:40000});
  await form.locator('[name=file]').setInputFiles({name:'relatório março.html', mimeType:'text/html', buffer:Buffer.from('<h1>olá</h1>')});
  await form.locator('[name=downloads]').fill('1');
  await form.locator('[name=password]').fill('seção 1');
  await form.locator('button[type=submit]').click();
  await page.locator('#send-out').waitFor();
  const link = await page.locator('#send-url').inputValue();
  assert(link.startsWith(PANEL + '/d/'));
  await page.locator('#links tr').first().waitFor();
  await shot('share-sent');

  // Who has it: the wrong password, the right one, the file, and no more.
  const client = await person();
  await client.goto(link);
  await client.locator('#password').fill('outra');
  await client.locator('#get').click();
  await flash(client, 'senha não é essa');
  await client.locator('#password').fill('seção 1');
  await shot('share-link', client);
  const [file] = await Promise.all([client.waitForEvent('download'), client.locator('#get').click()]);
  assert.equal(file.suggestedFilename(), 'relatório março.html');
  assert.equal(await text(file), '<h1>olá</h1>');
  await client.goto(link);
  assert.match(await client.locator('main').textContent(), /Este link acabou/);

  // Extended: the same address works again.
  await page.reload();
  await page.locator('#links [data-act=extend]').click();
  await page.locator('#extend-form [name=days]').fill('10');
  await shot('share-extend');
  await page.locator('#extend-form button[type=submit]').click();
  await page.waitForFunction(() => /1 de 4 downloads/.test(document.querySelector('#links').textContent));
  await client.goto(link);
  await client.locator('#password').waitFor();

  // Received: a link to send by, the file on the page, and gone.
  await page.locator('#place summary').click();
  const place = page.locator('#place-form');
  await place.locator('[name=label]').fill('Notas da Acme');
  await place.locator('button[type=submit]').click();
  await page.locator('#place-out').waitFor();
  const to = await page.locator('#place-url').inputValue();
  await client.goto(to);
  assert(!(await client.content()).includes('Acme'), 'only the owner sees what it is for');
  await client.locator('#file').setInputFiles({name:'notas.csv', mimeType:'text/csv', buffer:Buffer.from('1;2\n')});
  await shot('share-upload', client);
  await client.locator('#send').click();
  await flash(client, 'notas.csv foi enviado');
  assert.equal(await client.locator('#form').isVisible(), false);
  await page.reload();
  await page.locator('#got tr').waitFor();
  await shot('share-received');
  const [got] = await Promise.all([page.waitForEvent('download'), page.locator('#got [data-act=take]').click()]);
  assert.equal(await text(got), '1;2\n');
  await page.locator('#got [data-act=got-end]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.waitForFunction(() => !document.querySelector('#got').textContent);

  // Cancelled: nothing opens, and the server has no file of it.
  await page.locator('#links [data-act=end]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.waitForFunction(() => /Nenhum link/.test(document.querySelector('#links').textContent));
  await client.goto(link);
  assert.match(await client.locator('main').textContent(), /não é válido/);
  const ask = (path, body) => page.evaluate(async ([p, b]) => (await fetch(p, {method:'POST', headers:{'content-type':'application/json'}, body:JSON.stringify(b)})).json(), [path, body]);
  const kept = async () => (await ask('/api/files', {name:'vm-1'})).answer.sent;
  assert.deepEqual(await kept(), {files:0, bytes:0});

  // An agent: a file from its own program, and a robot's folder as a zip.
  const {key} = await ask('/api/web/agents', {label:'Helper', acts:{share:true}});
  const tool = async (name, args) => {
    const r = await fetch(PANEL + '/mcp', {method:'POST', headers:{authorization:`Bearer ${key}`, 'content-type':'application/json'},
      body:JSON.stringify({jsonrpc:'2.0', id:1, method:'tools/call', params:{name, arguments:args}})});
    const {result} = await r.json();
    return {bad:result.isError, ...JSON.parse(result.content[0].text)};
  };
  const {send_to} = await tool('share_upload', {name:'planilha.xlsx', days:1});
  const sent = await (await fetch(send_to, {method:'PUT', body:Buffer.from('PK...')})).json();
  assert.equal(sent.ok, true, JSON.stringify(sent));
  assert.equal((await fetch(send_to, {method:'PUT', body:'again'})).status, 409);
  await client.goto(sent.link);
  const [sheet] = await Promise.all([client.waitForEvent('download'), client.locator('#get').click()]);
  assert.equal(await text(sheet), 'PK...');
  assert.equal((await tool('robot_files', {server:'vm-1', robot:'ACME-1', folder:'out'})).in_folder[0].name, 'report.csv');
  const zip = await tool('share_robot_file', {server:'vm-1', robot:'ACME-1', path:'out', as_zip:true});
  await client.goto(zip.link);
  const [folder] = await Promise.all([client.waitForEvent('download'), client.locator('#get').click()]);
  assert.equal(folder.suggestedFilename(), 'out.zip');
  assert.match(await text(folder), /^PK/);
  const none = await tool('share_robot_file', {server:'vm-1', robot:'ACME-1', path:'none.csv'});
  assert.deepEqual([none.bad, none.code], [true, 'AGENT_NOT_FOUND']);
  await tool('cancel_link', {id:sent.id});
  assert.equal((await kept()).files, 0);

  // The same link from the files' own window, for a robot's folder.
  await page.goto(PANEL + '/');
  await shot('share-menu');
  assert.deepEqual(errors, []);
  await browser.close();
  console.log('shared files: ok');
})().catch(e => { console.error(e); process.exit(1); });
