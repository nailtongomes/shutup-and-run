// The web panel's AI agents (0.3.10), in a real browser, in both languages, on
// a desktop and a phone: a key made, shown once, used at /mcp, its logs tick,
// its rotation and its end; what it may do, a client's key and an app's sign-in (0.4.3); and Copy for AI in a job's log.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {URL, CREDENTIAL, TOKEN} = process.env;

async function mcp(key, method, params = {}) {
  const r = await fetch(URL + '/mcp', {method:'POST', headers:{'content-type':'application/json', authorization:`Bearer ${key}`},
    body:JSON.stringify({jsonrpc:'2.0', id:1, method, params})});
  return {status:r.status, body:r.status === 200 ? await r.json() : null};
}
// find_docs comes with every key of the owner's (quick.cjs).
const names = async key => (await mcp(key, 'tools/list')).body.result.tools.map(t => t.name).filter(n => n !== 'find_docs');
const tool = async (key, name, args = {}) => {
  const {body} = await mcp(key, 'tools/call', {name, arguments:args});
  assert.equal(body.result.isError, false, JSON.stringify(body));
  const text = body.result.content[0].text;
  // The panel's own address is in a link it gives.
  assert(!text.includes(TOKEN) && !text.replaceAll(new globalThis.URL(URL).host, '').includes('127.0.0.1'), 'a token or an address in ' + name);
  return JSON.parse(text);
};

async function check(browser, lang, width) {
  const context = await browser.newContext({locale:lang === 'pt' ? 'pt-BR' : 'en-US', viewport:{width, height:900},
    permissions:['clipboard-read', 'clipboard-write']});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  await page.addInitScript(l => { try { localStorage.setItem('monitor.lang', l); } catch {} }, lang);
  await page.goto(URL + '/login');
  assert.equal(await page.evaluate(c => fetch('/api/web/login', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({credential:c})}).then(r => r.status), CREDENTIAL), 200);
  // A Windows server's desktop with no address for screens on this panel: said, not a button that fails (0.3.13).
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({url:route.request().url().replace(/&since=\w+/, '')});
    const snapshot = await response.json();
    snapshot.servers.find(s => s.name === 'office-box').health.desktop = true;
    await route.fulfill({json:snapshot});
  });
  await page.evaluate(() => localStorage.setItem('monitor.selected', 'office-box'));
  await page.goto(URL + '/');
  await page.locator('#desktop-no-url').waitFor();
  assert.match(await page.locator('#desktop-no-url').textContent(), /MONITOR_SCREEN_URL/);
  assert.equal(await page.locator('[data-desktop]').count(), 0);
  await page.unrouteAll({behavior:'ignoreErrors'});
  await page.evaluate(() => localStorage.removeItem('monitor.selected'));
  await page.goto(URL + '/web');
  await page.locator('#agents p').waitFor();
  const label = `Agent ${lang} ${width} <b>`;
  // No name, no key.
  await page.locator('#agent-create').click();
  assert.equal(await page.locator('#agent-made').isVisible(), false);
  await page.locator('#agent-label').fill(label);
  await page.locator('#agent-create').click();
  await page.locator('#agent-made').waitFor();
  const first = await page.locator('#agent-key').inputValue();
  assert.match(first, /^sara_[0-9a-f]{64}$/);
  assert.equal(await page.locator('#agent-url').inputValue(), URL + '/mcp');
  await page.locator('#agent-copy-cli').click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()),
    `claude mcp add --transport http shutup-and-run ${URL}/mcp --header "Authorization: Bearer ${first}"`);
  assert(await page.locator('#agents').textContent().then(t => t.includes(label)), 'the name as typed, not as HTML');
  assert.deepEqual(await names(first), ['fleet_status', 'server_status', 'ended_jobs', 'coming_up', 'find_jobs', 'screenshot']);
  // The screenshot is ticked from the start (0.4.5): taken off, its tool goes.
  await page.locator('[data-agent-can="print"]').uncheck();
  for (let i = 0; i < 50 && (await names(first)).length > 5; i++) await page.waitForTimeout(100);
  assert.deepEqual(await names(first), ['fleet_status', 'server_status', 'ended_jobs', 'coming_up', 'find_jobs']);
  assert(await page.locator('[data-agent-new="print"]').isChecked(), 'ticked again for the next key');
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `no sideways scroll at ${width}`);

  // The logs tick asks first; refused, it stays off.
  const tick = page.locator('[data-agent-can="logs"]');
  await tick.click();
  await page.locator('dialog.ask button[type=button]').first().click();
  await page.waitForFunction(() => !document.querySelector('[data-agent-can="logs"]').checked);
  assert.equal((await names(first)).length, 5);
  await tick.click();
  await page.locator('dialog.ask button[type=submit]').click();
  for (let i = 0; i < 50 && (await names(first)).length < 6; i++) await page.waitForTimeout(100);
  assert.equal((await names(first)).at(-1), 'job_log');

  // What an agent reads is what the page shows.
  let fleet = await tool(first, 'fleet_status');
  for (let i = 0; i < 100 && !fleet.running.length; i++) { await page.waitForTimeout(200); fleet = await tool(first, 'fleet_status'); }
  assert.deepEqual(fleet.servers.map(s => s.server), ['rpa-server', 'office-box']);
  assert(fleet.running.length > 0);
  const one = await tool(first, 'server_status', {server:'rpa-server'});
  assert(one.machine.memory_total_mib > 0);
  const ended = await tool(first, 'ended_jobs', {failures_only:false, hours:168});
  assert(ended.totals.ended > 0 && ended.groups.length > 0, JSON.stringify(ended));
  assert.match((await tool(first, 'job_log', {server:'rpa-server', id:fleet.running[0].id})).log, /signed in/);

  // What it may do (0.4.3): a tick gives its tool; what may cost asks first.
  await page.locator('[data-agent-can="advance"]').click();
  for (let i = 0; i < 50 && !(await names(first)).includes('start_early'); i++) await page.waitForTimeout(100);
  await page.waitForFunction(() => document.querySelector('[data-agent-can="advance"]').checked);
  await page.locator('[data-agent-can="cancel"]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  for (let i = 0; i < 50 && !(await names(first)).includes('cancel_job'); i++) await page.waitForTimeout(100);
  assert.deepEqual((await names(first)).slice(5), ['job_log', 'start_early', 'cancel_job']);
  // Pause (0.4.6) asks first too, and what comes next needs no tick.
  await page.locator('[data-agent-can="pause"]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  for (let i = 0; i < 50 && !(await names(first)).includes('pause_server'); i++) await page.waitForTimeout(100);
  assert.deepEqual((await names(first)).slice(8), ['pause_server', 'resume_server']);
  const next = await tool(first, 'coming_up', {hours:168});
  assert(next.starting.length > 0 && next.servers_not_read.length === 0, JSON.stringify(next));
  const early = await mcp(first, 'tools/call', {name:'cancel_job', arguments:{id:'no-such-job'}});
  assert.equal(early.body.result.isError, true);

  // The operations agent (0.4.11): one button ticks what it needs, and the
  // log it links to is for the person: once, or live while the job runs.
  await page.locator('#agent-ops').click();
  assert.deepEqual(await page.evaluate(() => [...document.querySelectorAll('[data-agent-new]')].filter(b => !b.checked).map(b => b.dataset.agentNew)), ['logs', 'pause', 'apps', 'share']);
  assert(await page.locator('#agent-label').inputValue(), 'it has a name to change');
  await page.locator('#agent-create').click();
  await page.waitForFunction(old => document.getElementById('agent-key').value !== old, first);
  const ops = await page.locator('#agent-key').inputValue();
  const has = await names(ops);
  assert(['log_link', 'run_script', 'pause_repeat', 'clean_server', 'signs_of_life'].every(n => has.includes(n)) && !has.includes('job_log') && !has.includes('pause_server'), has.join());
  const [word] = (fleet.running[0].name || fleet.running[0].job_key).split(/[^\p{L}\d]+/u);
  const found = await tool(ops, 'find_jobs', {words:word.toUpperCase()});
  assert(found.jobs.length > 0, JSON.stringify(found));
  const reader = await context.newPage();
  reader.on('pageerror', e => errors.push(String(e)));
  const live = await tool(ops, 'log_link', {id:fleet.running[0].id});
  assert.equal(live.running, true);
  await reader.goto(live.link.replace(/^https:/, 'http:'));
  assert.equal(await reader.locator('#after').isVisible(), false);
  await reader.locator('#show').click();
  await reader.waitForFunction(() => document.getElementById('text').textContent.includes('signed in'));
  assert(await reader.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `no sideways scroll: log, ${width}`);
  const past = ended.groups.flatMap(g => g.newest)[0];
  const over = await tool(ops, 'log_link', {id:past.id});
  assert.equal(over.running, false);
  await reader.goto(over.link.replace(/^https:/, 'http:'));
  await reader.locator('#show').click();
  await reader.locator('#after').waitFor();
  const saved = reader.waitForEvent('download');
  await reader.locator('#save').click();
  assert.match((await saved).suggestedFilename(), /\.log$/);
  assert.equal((await reader.goto(over.link.replace(/^https:/, 'http:'))).status(), 410);
  await reader.close();
  await page.locator('#agents tr', {hasText:lang === 'pt' ? 'Operações' : 'Operations'}).locator('[data-agent-revoke]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.waitForFunction(() => document.querySelectorAll('[data-agent-revoke]').length === 1);

  // A client's agent: a key from their link's row, with the words to send it.
  await page.locator('#label').fill(`Acme ${lang} ${width}`);
  await page.locator('#prefixes').fill('invoice-');
  await page.locator('#create').click();
  await Promise.race([page.locator('#made').waitFor(), page.locator('dialog.ask').waitFor()]);
  if (await page.locator('dialog.ask').count()) await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('[data-link-agent]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.waitForFunction(old => document.getElementById('agent-key').value !== old, ops);
  const theirs = await page.locator('#agent-key').inputValue();
  await page.locator('#agent-copy-invite').click();
  const invite = await page.evaluate(() => navigator.clipboard.readText());
  assert(invite.startsWith(`Acme ${lang} ${width}, `) && invite.includes(theirs) && invite.includes(URL + '/mcp'), invite);
  assert.deepEqual(await names(theirs), ['my_jobs', 'job_log']);
  const mine = await tool(theirs, 'my_jobs');
  assert.equal(mine.client, `Acme ${lang} ${width}`);
  assert(!JSON.stringify(mine).includes('rpa-server'), 'no server in a client\'s answer');
  await page.locator('[data-revoke]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('#links p').waitFor();
  // Their key went with the link (that it opens nothing is a unit test's: a wrong key counts here).
  await page.waitForFunction(() => document.querySelectorAll('[data-agent-revoke]').length === 1);
  assert.equal((await mcp(first, 'ping')).status, 200);
  await page.reload();
  await page.locator('[data-agent-rotate]').waitFor();

  // An app that takes no key by hand (0.4.3): it registers, the page says who
  // asks and where it goes back to, and the key pasted there allows it.
  const back = 'https://app.example.com/callback';
  const {client_id} = await (await fetch(URL + '/oauth/register', {method:'POST', headers:{'content-type':'application/json'},
    body:JSON.stringify({client_name:'Agent <i>app</i>', redirect_uris:[back]})})).json();
  const verifier = 'v'.repeat(43), {createHash} = require('node:crypto');
  const query = new URLSearchParams({response_type:'code', client_id, redirect_uri:back, state:'s1', resource:URL + '/mcp',
    code_challenge:createHash('sha256').update(verifier).digest('base64url'), code_challenge_method:'S256'});
  await page.route(back + '*', route => route.fulfill({body:'back'}));
  await page.goto(`${URL}/oauth/authorize?${query}`);
  await page.locator('#allow').waitFor();
  assert(await page.locator('#who').textContent().then(t => t.includes('Agent <i>app</i>')), 'the name as sent, not as HTML');
  assert.equal(await page.locator('#host').textContent(), 'app.example.com');
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `no sideways scroll at ${width}`);
  await page.locator('#key').fill(first);
  await page.locator('#yes').click();
  await page.waitForURL(back + '*');
  const went = new URLSearchParams(page.url().split('?')[1]);
  assert.deepEqual([went.get('state'), went.get('iss')], ['s1', URL]);
  const tokens = await (await fetch(URL + '/oauth/token', {method:'POST', body:new URLSearchParams({grant_type:'authorization_code',
    client_id, code:went.get('code'), redirect_uri:back, code_verifier:verifier})})).json();
  assert.deepEqual(await names(tokens.access_token), await names(first), 'the rights of the key');
  await page.goto(URL + '/web');
  await page.waitForFunction(() => document.getElementById('agents').textContent.includes('app.example.com'));

  // Rotated, then revoked: each stops the key at once. Not shown after a reload.
  await page.locator('[data-agent-rotate]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.waitForFunction(() => document.getElementById('agent-key').value);
  const second = await page.locator('#agent-key').inputValue();
  assert.equal((await mcp(first, 'ping')).status, 401);
  assert.equal((await mcp(second, 'ping')).status, 200);
  await page.waitForFunction(() => !document.getElementById('agents').textContent.includes('app.example.com'));
  await page.reload();
  await page.locator('[data-agent-revoke]').waitFor();
  assert(!(await page.content()).includes(second));
  assert.equal(await page.locator('#agent-made').isVisible(), false);
  await page.locator('[data-agent-revoke]').click();
  await page.locator('dialog.ask button[type=submit]').click();
  await page.locator('#agents p').waitFor();
  assert.equal((await mcp(second, 'ping')).status, 401);

  // Copy for AI: how it ended and the log, in the page's language.
  await page.goto(URL + '/');
  await page.locator('[data-log]').first().waitFor();
  await page.evaluate(() => document.querySelector('[data-log]').click());
  await page.waitForFunction(() => document.getElementById('log-text').textContent.includes('signed in'));
  await page.locator('#log-ai').click();
  await page.waitForFunction(() => /Copied|Copiado/.test(document.getElementById('log-ai').textContent));
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  assert.match(copied, lang === 'pt' ? /Diga .*\n\nServidor: / : /Tell me .*\n\nServer: /);
  assert.match(copied, /-----\nportal: signed in\nqueue: 14 documents\nnf 3141: saved\n-----$/);
  assert(!copied.includes(TOKEN) && !copied.includes('undefined') && !copied.includes('null'), copied);
  // Signs of life by name (0.3.11): a prefix's scripts together, or trouble first.
  for (const [script, ok] of [['nfe-10', true], ['boleto-a', true], ['NFE-2', false], ['zeta', true]]) {
    await fetch(`${URL}/beat?script=${script}&machine=PC-${lang}-${width}&event=done&ok=${ok}`);
  }
  await page.goto(URL + '/beats');
  await page.locator('#filter').fill(`PC-${lang}-${width}`);
  const order = () => page.locator('#beats td:first-child strong').allTextContents();
  await page.waitForFunction(() => document.querySelectorAll('#beats tbody tr').length === 4);
  assert.deepEqual(await order(), ['boleto-a', 'NFE-2', 'nfe-10', 'zeta']);
  await page.locator('#order').selectOption('state');
  assert.equal((await order())[0], 'NFE-2');
  await page.reload();
  await page.locator('#beats strong').first().waitFor();
  assert.equal(await page.locator('#order').inputValue(), 'state', 'the order is kept');
  assert.deepEqual(errors, []);
  await context.close();
  console.log(`PASS: ${lang} ${width}: an agent's key, /mcp and Copy for AI`);
}

(async () => {
  const browser = await chromium.launch(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    for (const lang of ['en', 'pt']) for (const width of [1440, 390]) await check(browser, lang, width);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
