// A client's link to one file (1.2.0), whole: made on a real panel, opened by
// a browser with no session, in both languages, on a desktop and a phone.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const {chromium} = require('playwright');
const {URL, CREDENTIAL, SHOTS} = process.env;

async function check(browser, lang, width) {
  const options = {locale:lang === 'pt' ? 'pt-BR' : 'en-US', viewport:{width, height:900}, reducedMotion:'reduce', deviceScaleFactor: SHOTS ? 2 : 1};
  const owner = await browser.newContext(options);
  const page = await owner.newPage();
  await page.goto(URL + '/login');
  const post = (path, body) => page.evaluate(([p, b]) => fetch(p, {method:'POST', headers:{'content-type':'application/json'}, body:JSON.stringify(b)}).then(r => r.json()), [path, body]);
  await post('/api/web/login', {credential:CREDENTIAL});
  const made = await post('/api/web/downloads', {name:'rpa-server', robot:'ACME-1', path:'out/março.csv', downloads:2, days:7});
  assert(made.ok, JSON.stringify(made));

  const client = await browser.newContext({...options, acceptDownloads:true});
  const seen = await client.newPage();
  const errors = [];
  seen.on('pageerror', e => errors.push(String(e)));
  seen.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  const link = URL + new globalThis.URL(made.link).pathname;
  await seen.goto(link);
  assert.match(await seen.locator('#left').textContent(), /2/);
  assert.doesNotMatch(await seen.locator('body').textContent(), /ACME|março|rpa-server/);
  assert(await seen.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'no sideways scroll');
  if (SHOTS) await seen.screenshot({path:`${SHOTS}/download-${lang}-${width}.png`});
  for (const left of [1, 0]) {
    const [download] = await Promise.all([seen.waitForEvent('download'), seen.locator('#get').click()]);
    assert.equal(download.suggestedFilename(), 'março.csv');
    assert.equal(fs.readFileSync(await download.path(), 'utf8'), 'a;b\n1;2\n');
    if (left) {
      await seen.reload();
      assert.match(await seen.locator('#left').textContent(), /1/);
    }
  }
  assert.deepEqual(errors, []);
  const over = await seen.goto(link);
  assert.equal(over.status(), 410);
  const {links} = await page.evaluate(() => fetch('/api/web/downloads').then(r => r.json()));
  assert.equal(links.find(l => l.id === made.id).state, 'used');
  await post('/api/web/downloads/end', {id:made.id});
  await Promise.all([owner.close(), client.close()]);
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    for (const lang of ['en', 'pt']) for (const width of [390, 1280]) await check(browser, lang, width);
    console.log('download: ok');
  } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exit(1); });
