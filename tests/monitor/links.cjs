// A client's link by name (0.4.3), in a real browser, in both languages, on a
// desktop and a phone: its preview, the link, the client's page across two
// servers with nothing of either, the names changed, and a clash asked about.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {URL, CREDENTIAL} = process.env;

async function check(browser, lang, width) {
  const options = {locale:lang === 'pt' ? 'pt-BR' : 'en-US', viewport:{width, height:900}, reducedMotion:'reduce'};
  const errors = [];
  const open = async context => {
    const page = await context.newPage();
    page.on('pageerror', e => errors.push(String(e)));
    page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
    await page.addInitScript(l => { try { localStorage.setItem('monitor.lang', l); } catch {} }, lang);
    return page;
  };
  const fits = async (page, what) => assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${what}: no sideways scroll at ${width}`);
  const owner = await browser.newContext(options);
  const page = await open(owner);
  await page.goto(URL + '/login');
  assert.equal(await page.evaluate(c => fetch('/api/web/login', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({credential:c})}).then(r => r.status), CREDENTIAL), 200);
  // The panel's first reading of both servers.
  const read = () => page.evaluate(() => fetch('/api/state').then(r => r.json()).then(s => s.servers.every(x => x.jobs?.jobs?.length)));
  for (let i = 0; i < 60 && !(await read()); i++) await page.waitForTimeout(500);
  await page.goto(URL + '/web');
  await page.locator('#links p').waitFor();
  // By name is the way offered first; a server is the other.
  assert.equal(await page.locator('#prefixes').isVisible(), true);
  assert.equal(await page.locator('#server').isVisible(), false);
  await page.locator('#kind').selectOption('server');
  assert.equal(await page.locator('#prefixes').isVisible(), false);
  assert.equal(await page.locator('#server').isVisible(), true);
  await page.locator('#kind').selectOption('names');

  // Nothing typed asks for a name; then the preview: what it shows, what is
  // close, and what nobody sees.
  const label = `Acme ${lang} ${width} <b>`;
  await page.locator('#label').fill(label);
  await page.locator('#create').click();
  assert.equal(await page.locator('#made').isVisible(), false);
  await page.locator('#prefixes').fill('invoice, SCRAPE-');
  await page.locator('#preview').click();
  await page.locator('#preview-box').waitFor();
  const preview = await page.locator('#preview-box').textContent();
  for (const text of ['invoice-1042', 'rpa-server', 'scrape-prices-77', 'queue-x']) assert(preview.includes(text), text + ' in ' + preview);
  assert.equal(await page.locator('#preview-box > p.warn').count(), 1, 'a start with no separator is said');
  await fits(page, 'preview');
  // Typing again takes the old preview away.
  await page.locator('#prefixes').fill('invoice-, scrape-');
  assert.equal(await page.locator('#preview-box').isVisible(), false);
  await page.locator('[data-new="advance"]').check();
  await page.locator('#create').click();
  await page.locator('#made').waitFor();
  const link = await page.locator('#made-link').inputValue();
  assert(await page.locator('#links').textContent().then(t => t.includes(label) && t.includes('invoice-…')));
  await fits(page, 'links');

  // The client: jobs of both servers, and no word of either.
  const visitor = await browser.newContext(options);
  const view = await open(visitor);
  await view.goto(link);
  await view.waitForURL('**/view');
  await view.locator('#jobs tbody tr').nth(2).waitFor();
  assert.equal(await view.locator('#server').textContent(), label);
  let seen = await view.locator('main').textContent();
  for (const text of ['Robot NF 1', 'invoice-1043', 'scrape-prices-77']) assert(seen.includes(text), text + ' in ' + seen);
  for (const text of ['report', 'queue', 'rpa-server', 'office-box', 'example', 'inbox']) assert(!seen.includes(text), text + ' in ' + seen);
  assert.equal(await view.locator('#upcoming tbody tr').count(), 1, 'its own repeat only');
  await fits(view, 'view');

  // A second client with a start of the first: asked, and not made.
  await page.locator('#label').fill('Other');
  await page.locator('#prefixes').fill('invoice-1042');
  await page.locator('#create').click();
  assert((await page.locator('dialog.ask').textContent()).includes(label));
  await page.locator('dialog.ask button[type=button]').first().click();
  assert.equal(await page.locator('#links tbody tr').count(), 1);

  // The names changed: the client's page follows, with the same link.
  await page.locator('[data-names]').click();
  await page.locator('dialog.ask input').fill('queue-');
  await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('dialog.ask pre').waitFor();
  assert((await page.locator('dialog.ask pre').textContent()).includes('queue-x'));
  await page.locator('dialog.ask button[type=submit]').click();
  await page.waitForFunction(() => document.getElementById('links').textContent.includes('queue-…'));
  await view.reload();
  await view.locator('#upcoming tbody tr').nth(1).waitFor();
  seen = await view.locator('main').textContent();
  assert(!seen.includes('invoice') && !seen.includes('scrape'), seen);
  // Starting its own repeat early is asked by the reference the panel gave.
  assert.equal(await view.locator('[data-advance]').count(), 1);

  await page.locator('[data-revoke]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('#links p').waitFor();
  assert.deepEqual(errors, []);
  await owner.close();
  await visitor.close();
  console.log(`PASS: ${lang} ${width}: a client's link by name`);
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    for (const lang of ['en', 'pt']) for (const width of [1440, 390]) await check(browser, lang, width);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
