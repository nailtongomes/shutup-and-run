// A Windows server's desktop on the web panel (0.3.12), in a real browser, in
// both languages, on a desktop and a phone: watched, no key or click reaches
// it; controlled, they do; and the line of a new Windows server.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {URL: PANEL, CREDENTIAL, SENT, SHOTS} = process.env;
const TEXTS = require('../../src/monitor/ui/i18n.json');

const sent = async () => (await fetch(SENT)).json();
const until = async (what, test) => {
  for (let i = 0; i < 100; i++) { if (await test()) return; await new Promise(r => setTimeout(r, 100)); }
  throw new Error('never: ' + what);
};

async function check(browser, lang, width) {
  const T = TEXTS[lang].desktop, M = TEXTS[lang].monitor;
  const context = await browser.newContext({locale:lang === 'pt' ? 'pt-BR' : 'en-US', viewport:{width, height:800},
    permissions:['clipboard-read', 'clipboard-write']});
  const errors = [];
  context.on('page', p => {
    p.on('pageerror', e => errors.push(String(e)));
    p.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  });
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  await page.addInitScript(l => { try { localStorage.setItem('monitor.lang', l); localStorage.setItem('monitor.selected', 'win-box'); } catch {} }, lang);
  await page.goto(PANEL + '/login');
  assert.equal(await page.evaluate(c => fetch('/api/web/login', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({credential:c})}).then(r => r.status), CREDENTIAL), 200);
  await page.goto(PANEL + '/');
  await page.locator('[data-desktop="watch"]').waitFor();
  assert.equal(await page.locator('[data-desktop="watch"]').textContent(), M.desktop_watch);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `no sideways scroll at ${width}`);

  assert.equal(await page.locator('#desktop-no-url').count(), 0);
  // What opening it takes, said beside the button (0.4.2).
  assert.match(await page.locator('#desktop-cost').textContent(), lang === 'pt' ? /40 MiB, 0,31 CPU .*0,62.*80 KiB\/s/ : /40 MiB, 0\.31 CPU .*0\.62.*80 KiB\/s/);
  // Nothing changed: only the time comes, and the page keeps what it shows (0.3.13).
  await page.waitForResponse(async r => r.url().includes('&since=') && (await r.json()).same === true, {timeout:30000});
  await page.locator('[data-desktop="watch"]').waitFor();
  // A Windows server updates itself (0.3.14); one before that answers no, and
  // the page gives the line to run at the machine.
  let updates = 0;
  await page.route('**/api/upgrade', route => {
    assert.deepEqual(route.request().postDataJSON(), {name:'win-box'});
    updates++;
    return route.fulfill({json: updates === 1
      ? {ok:false, status:409, answer:{code:'UPGRADE_UNAVAILABLE', error:'update it at the machine'}}
      : {ok:true, status:202, answer:{started:true, version:'0.3.14', latest:'0.3.15'}}});
  });
  await page.locator('[data-upgrade]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('dialog.ask pre').waitFor();
  assert.match(await page.locator('dialog.ask pre').textContent(), /^irm https:.*install\.ps1 \| iex$/);
  await page.locator('dialog.ask button[type=submit]').click();
  await until('the line copied', async () => /install\.ps1 \| iex$/.test(await page.evaluate(() => navigator.clipboard.readText())));
  await page.locator('[data-upgrade]:not([disabled])').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.getByText(/0\.3\.14.*0\.3\.15/).first().waitFor();
  assert.equal(updates, 2);

  const open = async (how, confirm) => {
    const [tab] = await Promise.all([context.waitForEvent('page'), (async () => {
      await page.locator(`[data-desktop="${how}"]`).click();
      if (confirm) await page.locator('dialog.ask button[type=submit]').click();
    })()]);
    await tab.locator('#desk canvas').waitFor();
    // The machine's picture, not a black page.
    await until('the picture', () => tab.evaluate(() => {
      const c = document.querySelector('#desk canvas');
      return c.width === 400 && String([...c.getContext('2d').getImageData(200, 150, 1, 1).data].slice(0, 3)) === '30,120,200';
    }));
    assert.equal(await tab.locator('#name').textContent(), 'win-box');
    assert(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth
      && document.documentElement.scrollHeight <= innerHeight + 1), `the desktop fits at ${width}`);
    return tab;
  };
  const click = async tab => {
    const box = await tab.locator('#desk canvas').boundingBox();
    await tab.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  };

  // Watching: nothing of the mouse or the keyboard, not even when the page
  // is told to send it.
  let before = (await sent()).length;
  const watch = await open('watch');
  assert.equal(await watch.locator('#state').textContent(), T.watching);
  assert.equal(await watch.locator('#cad').isVisible() || await watch.locator('#text').isVisible(), false);
  await click(watch);
  await watch.keyboard.type('abc');
  await watch.waitForTimeout(500);
  assert.equal((await sent()).length, before, 'a watched desktop got input');
  if (SHOTS) await watch.screenshot({path:`${SHOTS}/watch-${lang}-${width}.png`});
  await watch.close();

  // Refused, nothing opens.
  await page.locator('[data-desktop="control"]').click();
  await page.locator('dialog.ask button[type=button]').first().click();
  assert.equal(context.pages().length, 1);

  const tab = await open('control', true);
  assert.equal(await tab.locator('#state').textContent(), T.controlling);
  before = (await sent()).length;
  const since = async () => (await sent()).slice(before);
  await click(tab);
  await until('the click', async () => (await since()).some(([k, b, x, y]) => k === 'pointer' && b === 1 && Math.abs(x - 200) < 4 && Math.abs(y - 150) < 4));
  await tab.keyboard.press('a');
  // Pressed and let go: the next count starts after both.
  await until('the key', async () => { const keys = (await since()).map(String); return keys.includes('key,1,97') && keys.includes('key,0,97'); });
  before = (await sent()).length;
  await tab.locator('#cad').click();
  await until('Ctrl+Alt+Del', async () => (await since()).filter(e => e[0] === 'key').length >= 6);
  assert.deepEqual((await since()).filter(e => e[0] === 'key').slice(0, 3).map(e => e[2]), [0xffe3, 0xffe9, 0xffff]);
  // Text, typed key by key and put in the clipboard.
  before = (await sent()).length;
  await tab.locator('#text').click();
  await tab.locator('#text-value').fill('Olá\n');
  if (SHOTS) await tab.screenshot({path:`${SHOTS}/text-${lang}-${width}.png`});
  await tab.locator('#text-type').click();
  await until('the text typed', async () => (await since()).filter(e => e[0] === 'key').length >= 8);
  assert.deepEqual((await since()).filter(e => e[0] === 'key' && e[1]).map(e => e[2]), [0x4f, 0x6c, 0xe1, 0xff0d]);
  await tab.locator('#text').click();
  assert.equal(await tab.locator('#text-value').inputValue(), '', 'a text sent is not kept');
  await tab.locator('#text-value').fill('demo text');
  await tab.locator('#text-put').click();
  await until('the clipboard', async () => (await since()).some(e => String(e) === 'text,demo text'));
  // Ended and opened again, on the same screen.
  await tab.locator('#end').click();
  await tab.locator('#over').waitFor();
  assert.equal(await tab.locator('#why').textContent(), T.closed_you);
  if (SHOTS) await tab.screenshot({path:`${SHOTS}/closed-${lang}-${width}.png`});
  await tab.locator('#again').click();
  await tab.locator('#cad').waitFor();
  assert.equal(await tab.locator('#over').isVisible(), false);

  // On the server's page while it is open; closed there, its page stays shut (0.3.13).
  const open_ = page.locator('.desktop-open');
  await until('the open screen on the page', async () => await open_.count() === 1);
  const words = M.desktop_controlling.split('{}')[0].trim();
  assert((await open_.textContent()).includes(words));
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `the open screen fits at ${width}`);
  if (SHOTS) await page.screenshot({path:`${SHOTS}/open-${lang}-${width}.png`});
  assert.equal(await page.locator('#desktop-problem').count(), 0);
  await page.locator('[data-desktop-end]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await tab.locator('#over').waitFor();
  await until('no open screen on the page', async () => await open_.count() === 0);
  await tab.close();
  assert.deepEqual(errors.filter(e => !/404|websockify/.test(e)), []);

  // Why it does not open now, in the person's language.
  await fetch(SENT.replace('/sent', '/say/DESKTOP_NO_SESSION'));
  await page.locator('#desktop-problem').waitFor({timeout:30000});
  assert.match(await page.locator('#desktop-problem').textContent(), lang === 'pt' ? /Nenhuma sessão/ : /No session/);
  if (SHOTS) await page.screenshot({path:`${SHOTS}/problem-${lang}-${width}.png`});
  await fetch(SENT.replace('/sent', '/say/ready'));
  await page.locator('#desktop-problem').waitFor({state:'detached', timeout:30000});

  // A screenshot an agent asked for (0.4.5): a link that a preview does not
  // use up, and whose button shows the picture once, on a page with no session.
  const made = await page.evaluate(label => fetch('/api/web/agents', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({label, acts:{files:true}})}).then(r => r.json()), `Print ${lang} ${width}`);
  const ask = async (name, args) => {
    const answer = await (await fetch(PANEL + '/mcp', {method:'POST', headers:{'content-type':'application/json', authorization:`Bearer ${made.key}`},
      body:JSON.stringify({jsonrpc:'2.0', id:1, method:'tools/call', params:{name, arguments:args}})})).json();
    assert.equal(answer.result.isError, false, JSON.stringify(answer));
    return JSON.parse(answer.result.content[0].text);
  };
  const print = await ask('screenshot', {server:'win-box'});
  assert.equal(print.size, '400x300');
  assert(!(await (await fetch(print.link)).text()).includes('win-box'), 'a preview reads the server\'s name');
  const P = TEXTS[lang].print;
  const phone = await browser.newContext({locale:lang === 'pt' ? 'pt-BR' : 'en-US', viewport:{width, height:800}});
  const shown = await phone.newPage();
  const wrong = [];
  shown.on('pageerror', e => wrong.push(String(e)));
  shown.on('console', m => { if (m.type() === 'error') wrong.push(m.text()); });
  await shown.goto(print.link);
  assert.equal(await shown.locator('#show').textContent(), P.show);
  assert.equal(await shown.locator('#picture').isVisible(), false);
  if (SHOTS) await shown.screenshot({path:`${SHOTS}/print-button-${lang}-${width}.png`});
  await shown.locator('#show').click();
  await until('the screenshot', () => shown.evaluate(() => {
    const i = document.getElementById('picture');
    if (i.naturalWidth !== 400) return false;
    const c = document.createElement('canvas');
    c.width = 400; c.height = 300;
    c.getContext('2d').drawImage(i, 0, 0);
    return String([...c.getContext('2d').getImageData(200, 150, 1, 1).data].slice(0, 3)) === '30,120,200';
  }));
  assert.equal(await shown.locator('#what').textContent(), 'win-box');
  assert.equal(await shown.locator('#show').isVisible(), false);
  assert(await shown.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `the screenshot fits at ${width}`);
  const [saved] = await Promise.all([shown.waitForEvent('download'), shown.locator('#save').click()]);
  assert.match(saved.suggestedFilename(), /^print-\d{14}\.png$/);
  if (SHOTS) await shown.screenshot({path:`${SHOTS}/print-${lang}-${width}.png`});
  assert.deepEqual(wrong, []);
  assert.equal((await shown.reload()).status(), 410);
  assert.equal(await shown.locator('#show').count(), 0);

  // A file of the machine's folder (0.4.6), the same way: whole, by its name.
  wrong.length = 0;
  const [listed] = (await ask('output_files', {server:'win-box'})).files;
  const file = await ask('file_link', {server:'win-box', file:listed.file});
  assert(!(await (await fetch(file.link)).text()).includes('relat'), 'a preview reads the file\'s name');
  const F = TEXTS[lang].file;
  await shown.goto(file.link);
  assert.equal(await shown.locator('#get').textContent(), F.get);
  if (SHOTS) await shown.screenshot({path:`${SHOTS}/file-button-${lang}-${width}.png`});
  const [got] = await Promise.all([shown.waitForEvent('download'), shown.locator('#get').click()]);
  assert.equal(got.suggestedFilename(), 'relatório março.csv');
  assert.equal(require('node:fs').readFileSync(await got.path(), 'utf8'), 'a;b\n1;2\n');
  assert.equal(await shown.locator('#name').textContent(), 'relatório março.csv');
  assert.equal(await shown.locator('#flash').isVisible(), false);
  const [again] = await Promise.all([shown.waitForEvent('download'), shown.locator('#save').click()]);
  assert.equal(again.suggestedFilename(), 'relatório março.csv');
  if (SHOTS) await shown.screenshot({path:`${SHOTS}/file-${lang}-${width}.png`});
  assert(await shown.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `the file fits at ${width}`);
  assert.deepEqual(wrong, []);
  assert.equal((await shown.reload()).status(), 410);
  await phone.close();
  await page.evaluate(id => fetch('/api/web/agents/revoke', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({id})}), made.agent.id);

  // + New server: a Windows one is asked for addresses of scripts.
  await page.evaluate(() => document.getElementById('ns-dialog').showModal());
  const allow = page.locator('#ns-allow');
  await page.locator('#ns-form [name=windows]').check();
  assert.equal(await allow.textContent(), M.ns_allow_windows);
  assert(await page.locator('#ns-desktop').isVisible());
  assert(await page.locator('#ns-scripts').isVisible());
  if (SHOTS) await page.screenshot({path:`${SHOTS}/new-${lang}-${width}.png`});
  await page.locator('#ns-form [name=windows]').uncheck();
  assert.equal(await allow.textContent(), M.ns_allow);
  assert.equal(await page.locator('#ns-desktop').isVisible(), false);
  assert.equal(await page.locator('#ns-scripts').isVisible(), false);
  await context.close();
}

(async () => {
  const browser = await chromium.launch({...(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {}),
    // Without a UTF-8 locale Chromium saves a name with an accent as `download`.
    env:{...process.env, LC_ALL:'C.UTF-8'}});
  try {
    for (const lang of ['en', 'pt']) for (const width of [1280, 390]) await check(browser, lang, width);
  } finally { await browser.close(); }
  console.log('monitor desktop: passed');
})().catch(e => { console.error(e); process.exit(1); });
