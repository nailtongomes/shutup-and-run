// Small scripts on the web panel (0.4.10), in a real browser, in both
// languages, on a desktop and a phone: a server's labels, a key that only
// runs scripts and its limit, and the page How to. That a script runs is
// tests/server/quick.py's.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {URL, CREDENTIAL} = process.env;

async function check(browser, lang, width) {
  const context = await browser.newContext({viewport:{width, height:900}, permissions:['clipboard-read', 'clipboard-write']});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  await page.addInitScript(l => { try { localStorage.setItem('monitor.lang', l); } catch {} }, lang);
  const narrow = async where => assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `no sideways scroll: ${where}, ${width}`);
  await page.goto(URL + '/guides');
  assert.equal(new globalThis.URL(page.url()).search, '?to=/guides');
  assert.equal(await page.evaluate(c => fetch('/api/web/login', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({credential:c})}).then(r => r.status), CREDENTIAL), 200);

  // Labels: typed in the server's form, on its card, found by the search.
  await page.goto(URL + '/');
  await page.locator('#servers [data-select="rpa-server"]').click();
  await page.locator('[data-edit="rpa-server"]').click();
  await page.locator('[name=labels]').fill(' br, Scripts,, br, Sandbox, escritorio-2 ');
  await page.locator('#form-save').click();
  await page.locator('#server-labels').waitFor();
  // Chips on the big card and small ones among the servers (0.4.12): the two
  // that let scripts in come first, and look different when they do not.
  const chips = where => page.locator(where + ' .label-chip').evaluateAll(all => all.map(c => c.textContent + (c.classList.contains('off') ? ' off' : '')));
  const card = '.server-card:has([data-select="rpa-server"])';
  assert.deepEqual(await chips('#server-labels'), ['scripts', 'sandbox', 'br', 'escritorio-2']);
  assert.deepEqual(await chips(card), ['scripts', 'sandbox', 'br', '+1']);
  assert.equal(await page.locator('.server-card .label-chips:not(:empty)').count(), 1, 'a server without labels shows none');
  await narrow('chips');
  for (const view of ['list', 'cards']) {
    await page.locator(`[data-view="${view}"]`).click();
    assert(await page.locator(card + ' .label-chip.scripts').isVisible(), view);
    const inside = await page.locator(card).evaluate(c => [...c.querySelectorAll('.label-chip')].every(l => l.getBoundingClientRect().right <= c.getBoundingClientRect().right));
    assert(inside, `the chips stay in the card: ${view}, ${width}`);
    await narrow('chips, ' + view);
  }
  await page.locator('#server-search').fill('scripts');
  await page.waitForFunction(() => document.querySelectorAll('.server-card:not([hidden])').length === 1);
  await narrow('monitor');
  await page.locator('[data-edit="rpa-server"]').click();
  assert.equal(await page.locator('[name=labels]').inputValue(), 'br, scripts, sandbox, escritorio-2');
  await page.locator('[name=labels]').fill('');
  await page.locator('#form-save').click();
  await page.locator('#server-labels').waitFor({state:'detached'});
  await page.locator('#server-search').fill('');

  // A key that runs scripts and nothing else.
  await page.goto(URL + '/web');
  await page.locator('#runs p').waitFor();
  await page.locator('#run-label').fill(`Batch ${lang} <b>`);
  await page.locator('#run-hour').fill('50');
  await page.locator('#run-create').click();
  await page.locator('#run-made').waitFor();
  const key = await page.locator('#run-key').inputValue();
  assert.match(key, /^sara_[0-9a-f]{64}$/);
  assert.equal(await page.locator('#run-url').inputValue(), URL + '/api/run');
  await page.locator('#runs td').first().waitFor();
  assert(await page.locator('#runs').textContent().then(t => t.includes(`Batch ${lang} <b>`)), 'the name as typed, not as HTML');
  assert(!await page.locator('#agents').textContent().then(t => t.includes('Batch')), 'not among those that read');
  await page.locator('#run-copy-curl').click();
  assert((await page.evaluate(() => navigator.clipboard.readText())).startsWith(`curl -sS ${URL}/api/run -H "Authorization: Bearer ${key}"`));
  await narrow('web');
  await page.locator('[data-run-hour]').fill('60');
  await page.locator('[data-run-hour]').blur();
  const limit = () => page.evaluate(() => fetch('/api/web/agents').then(r => r.json()).then(d => d.agents.find(a => a.run).run.per_hour));
  for (let i = 0; i < 50 && await limit() !== 60; i++) await page.waitForTimeout(100);
  assert.equal(await limit(), 60);
  const api = (path, body) => fetch(URL + path, {method:body ? 'POST' : 'GET', headers:{'content-type':'application/json', authorization:`Bearer ${key}`}, body:body && JSON.stringify(body)});
  assert.deepEqual((await (await api('/api/run/servers')).json()).servers, [], 'no server has the label');
  const refused = await api('/api/run', {code:'print(1)'});
  assert.deepEqual([refused.status, (await refused.json()).code], [409, 'NO_SERVER']);
  const tools = await (await api('/mcp', {jsonrpc:'2.0', id:1, method:'tools/list'})).json();
  assert.deepEqual(tools.result.tools.map(t => t.name), ['run_script', 'run_servers', 'run_status', 'run_cancel', 'find_docs']);
  await page.locator('#runs [data-agent-revoke]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('#runs p').waitFor();
  assert.equal(await page.locator('#run-made').isVisible(), false);
  assert.equal((await api('/api/run/servers')).status, 401);

  // How to: what one looks for, the snippet with this panel's address.
  await page.goto(URL + '/');
  await page.locator('#guides-link').click();
  await page.locator('#guides section').first().waitFor();
  await narrow('guides');
  await page.locator('#find').fill(lang === 'pt' ? 'REPETIÇÃO noite' : 'repeat night');
  assert.deepEqual(await page.locator('#guides section:not([hidden])').evaluateAll(all => all.map(s => s.id)), ['repeat']);
  await page.locator('#find').fill('zzzz');
  assert(await page.locator('#none').isVisible());
  await page.locator('#find').fill('threads');
  await page.locator('#run-batch [data-copy]').click();
  const snippet = await page.evaluate(() => navigator.clipboard.readText());
  assert(snippet.includes(`"${URL}"`) && !snippet.includes('PANEL'), snippet);
  for (const link of await page.locator('#guides a').evaluateAll(all => all.map(a => a.href))) {
    assert(link.startsWith('https://github.com/nailtongomes/shutup-and-run/blob/main/docs/'), link);
  }
  assert.deepEqual(errors, []);
  await context.close();
}

(async () => {
  const browser = await chromium.launch({executablePath:process.env.CHROMIUM || undefined});
  try {
    for (const [lang, width] of [['pt', 1280], ['en', 390]]) await check(browser, lang, width);
  } finally { await browser.close(); }
  console.log('PASS: labels, a key for small scripts, How to (EN/PT, desktop and phone)');
})().catch(error => { console.error(error); process.exit(1); });
