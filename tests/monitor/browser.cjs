// Against scripts/monitor-scene.py + monitor, or an equivalent local fixture.
// URL=http://127.0.0.1:18795 node tests/monitor/browser.cjs
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const URL = process.env.URL || 'http://127.0.0.1:18795/';
let axe;
try { axe = require.resolve('axe-core/axe.min.js'); } catch (error) {
  if (error.code !== 'MODULE_NOT_FOUND') throw error;
}


const wholeUrl = route => route.request().url().replace(/&since=\w+/, '');

async function openPush(page, name) {
  await page.locator(`#servers [data-select="${name}"]`).click();
  await page.locator('#detail [data-push-server]').click();
}

async function checkFleet(browser, lang, width) {
  const context = await browser.newContext({
    viewport: {width, height: 900}, reducedMotion: 'reduce', bypassCSP: Boolean(axe),
  });
  await context.addInitScript(lang => {
    localStorage.setItem('monitor.lang', lang);
    // 0.3.4 used to store this even when it opened Observation itself.
    localStorage.setItem('monitor.open.observe-card', '1');
  }, lang);
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  let revision = 0;
  let releasePush;
  let pendingPush;
  const waitToReply = new Promise(resolve => { releasePush = resolve; });
  const pushed = new Promise(resolve => { pendingPush = resolve; });
  const targets = [];
  let holdReply = false;
  await page.route('**/api/state?*', async route => {
    // Whole each time: the page's `since` would answer `same`.
    const response = await route.fetch({url: wholeUrl(route)});
    const snapshot = await response.json();
    const [first, second] = snapshot.servers;
    first.display_name = 'Operações';
    first.health.slots_free = 4;
    first.health.slots_used = 4;
    first.health.slots_total = 8;
    first.health.max_jobs_per_key = 1;
    first.ended.jobs[0].reason = 'launcher_kill';
    first.repeats.yielding = 0;
    // 0.3.9: a job that starts has no screen yet; a server at the monitor's version is not "update available".
    first.jobs.jobs[0].phase = 'starting';
    second.health.version = snapshot.version;
    const failed = first.repeats.repeats.at(-1);
    failed.stats = {...failed.stats, consecutive_failures:3};
    failed.failures = 3;
    failed.state = 'backoff';
    snapshot.servers = [first, second, ...Array.from({length: 18}, (_, index) => {
      const server = structuredClone(second);
      server.name = `worker-${index + 1}`;
      server.binding = server.name;
      server.display_name = `Worker ${index + 1}${index === 3 ? " · " + revision : ""}`;
      // Every third server is full: its jobs fill the fleet's list.
      server.jobs = {jobs: index % 3 === 0 ? first.jobs.jobs.map((job, n) => ({...job, id: `${index}${n}`.padEnd(64, 'c')})) : []};
      server.health.slots_total = 8;
      server.health.slots_used = index % 3 === 0 ? 8 : index % 3 === 1 ? 2 : 0;
      server.health.slots_free = 8 - server.health.slots_used;
      if (index === 1) {
        server.health.machine.min_free_disk_bytes = 1024 ** 3;
        server.health.machine.disk_free_bytes = 512 * 1024 ** 2;
        server.health.machine.shortage = null;
      }
      if (index === 4) {
        server.repeats_failed = true;
        server.ended_failed = true;
        server.ended = null;
      }
      if (index === 2) server.code = 'MONITOR_UNREACHABLE';
      return server;
    })];
    first.ended.jobs.push({...first.ended.jobs.at(-1), id:'f'.repeat(64), label:'Failing robot', job_key:'failing-robot',
      reason:'exited', exit_code:1, oom_killed:false, ended_at:snapshot.now - 60});
    // Three short ones: nothing to do, a start that failed, one that broke.
    const done = first.ended.jobs[1];
    first.ended.jobs.unshift(
      {...done, id:'1'.repeat(64), label:null, job_key:'short-idle', duration_secs:12, reason:'exited', exit_code:0, ended_at:snapshot.now - 120},
      {...done, id:'2'.repeat(64), label:null, job_key:'short-no-start', duration_secs:null, started_at:null, reason:'start_failed', exit_code:null, ended_at:snapshot.now - 120},
      {...done, id:'3'.repeat(64), label:null, job_key:'short-broken', duration_secs:59, reason:'exited', exit_code:1, ended_at:snapshot.now - 120});
    // A busy hour: the 100 jobs read all ended in it, so the count is partial.
    while (first.ended.jobs.length < 100) first.ended.jobs.push({...done, id:String(first.ended.jobs.length).padEnd(64, 'e'),
      reason:'exited', exit_code:0, ended_at:snapshot.now - 120});
    for (const job of first.ended.jobs) job.ended_at = Math.max(job.ended_at, snapshot.now - 3000);
    const notices = snapshot.servers.flatMap(server => (server.jobs?.jobs || []).map(job => ({key:'over-' + job.id, severity:'notice',
      since:snapshot.now, code:'OBSERVE_JOB_OVERRUNNING', server:server.name, job:job.id, acknowledged:false})));
    snapshot.observe = {findings: [{key:'disk-test', severity:'warning', since:snapshot.now, code:'OBSERVE_DISK_LOW',
      server:first.name, hint:'Check disk space', acknowledged:false},
      // The same cause as the server's own line: said once.
      {key:'down-test', severity:'warning', since:snapshot.now, code:'MONITOR_UNREACHABLE', server:'worker-3', acknowledged:false},
      {key:'cpu-test', severity:'warning', since:snapshot.now, code:'OBSERVE_JOB_CPU_SUSTAINED', server:first.name,
        job:first.jobs.jobs.at(-1).id, acknowledged:false}, ...notices]};
    snapshot.templates = [{name:'Queue', count:1, request:{image:'alpine:3.22'}}];
    snapshot.relays = [{name:'relay-fixture', address:'relay.example:7000', ok_at:snapshot.now,
      pcs:[{id:'relay-workstation', connected:true}]}];
    await route.fulfill({response, json:snapshot});
  });
  await page.route('**/api/images/state', route => route.fulfill({json:{ok:true, answer:{state:'ready'}}}));
  await page.route('**/api/drain', route => route.fulfill({json:{ok:true}}));
  await page.route('**/api/cancel', route => route.fulfill({json:{ok:true}}));
  await page.route('**/api/repeats/run', route => route.fulfill({json:{ok:true,answer:{}}}));
  await page.route('**/api/push', async route => {
    targets.push(route.request().postDataJSON());
    const delayed = holdReply;
    if (delayed) { pendingPush(); await waitToReply; }
    await route.fulfill({json:{ok:true,sent:1,asked:1,accepted:1,already_there:0,by_answer:{[delayed ? "old-response" : "202"]:1},jobs:[]}});
  });

  try {
    await page.goto(URL);
    await page.waitForFunction(() => document.querySelectorAll('#servers .server-card').length === 20);
    assert.match(await page.locator('#monitor-header h1').textContent(), /^ShuR/);
    assert.equal(await page.locator('#detail [data-drain]').count(), 0, 'a server must be chosen explicitly');
    assert.equal(await page.locator('#observe-card').evaluate(el => el.open), false);
    assert.equal(await page.locator('#overview').count(), 0, 'no second fleet list');
    assert.equal(await page.locator('#servers .server-card').count(), 20);
    // 0.4.14: a card keeps its place, whatever its server is doing: by system, then by name.
    const placed = () => page.locator('#servers .server-card [data-select]').evaluateAll(rows => rows.map(row => row.dataset.select));
    const order = await placed();
    const numbered = order.filter(name => name.startsWith('worker-'));
    assert.deepEqual(numbered, [...numbered].sort((a, b) => Number(a.slice(7)) - Number(b.slice(7))));
    assert.match(await page.locator('#servers [data-select="worker-2"]').locator('..').textContent(), /Disk below minimum|Disco abaixo do mínimo/);
    assert.match(await page.locator('#servers [data-select="rpa-server"]').locator('../..').textContent(), /4\/8 (in use|em uso)/);
    assert.match(await page.locator('#coverage').textContent(), /19.*20/);
    // With no server chosen, the work of the whole fleet, each row aimed at its own server.
    const work = page.locator('#fleet-work tbody tr');
    assert(await work.count() >= 1);
    assert.match(await work.first().textContent(), /Above usual|Acima do normal/, 'a job Observation marks comes first');
    const marked = await page.locator('#fleet-work tr.flagged').count();
    assert(marked >= 1 && marked * 2 < await work.count(), `a notice is not marked: ${marked} of ${await work.count()}`);
    assert.match(await page.locator('[data-tile="failures"] b').textContent(), /^≥ \d+$/, 'a busy hour is said to be partial');
    assert.match(await page.locator('#fleet-failures').textContent(), /Failing robot/);
    // 0.3.9: Take control only on a job that runs; which servers to update, on their cards.
    const startingId = await page.evaluate(() => fetch('/api/state?x=1').then(r => r.json()).then(s => s.servers[0].jobs.jobs[0].id));
    assert.equal(await page.locator(`#fleet-work [data-screen="${startingId}"]`).count(), 0, 'no screen while a job starts');
    assert.equal(await page.locator(`#fleet-work [data-log="${startingId}"]`).count(), 1);
    assert.match(await page.locator('#servers [data-select="rpa-server"]').locator('../..').textContent(), /outdated|desatualizado/);
    assert.doesNotMatch(await page.locator('#servers [data-select="office-box"]').locator('../..').textContent(), /outdated|desatualizado/);
    assert.equal(await page.locator('[data-tile="failures"] b').textContent(), await page.locator('#fleet-failures h2 span').textContent());
    if (width === 390) {
      // A phone: failures before the jobs, the first jobs only, and attention counted at the top.
      assert.equal(await page.locator('#fleet-work tbody tr:visible').count(), 8);
      const tops = await page.evaluate(() => ['#fleet-failures', '#fleet-work'].map(s => document.querySelector(s).getBoundingClientRect().top + scrollY));
      assert(tops[0] < tops[1] && tops[0] < 3 * 900, JSON.stringify(tops));
      assert(await page.locator('#attention-link').isVisible());
      await page.locator('[data-work-all="true"]').click();
      assert.equal(await page.locator('#fleet-work tbody tr:visible').count(), await work.count());
      await page.locator('[data-work-all="false"]').click();
      const small = await page.evaluate(() => [...document.querySelectorAll('button, select, input, summary, a')].filter(el => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && r.height < 32 && !['checkbox', 'radio'].includes(el.type) && el.closest('#monitor-main, #monitor-header');
      }).map(el => el.outerHTML.slice(0, 80)));
      assert.deepEqual(small, [], 'controls of at least 32 px on a phone');
    }
    const more = page.locator('#more-menu');
    await more.locator('summary').click();
    await page.keyboard.press('Escape');
    assert.equal(await more.evaluate(el => el.open), false, 'Esc closes the More menu');
    assert(await more.locator('summary').evaluate(el => el === document.activeElement));
    await page.locator('#fleet-work [data-cancel][data-server="rpa-server"]').first().click();
    assert.match(await page.locator('dialog.ask').textContent(), /Operações/, 'the name the card shows');
    assert.doesNotMatch(await page.locator('dialog.ask').textContent(), /[0-9a-f]{20}/, 'a job by its name, not its 64 characters');
    const [fleetCancel] = await Promise.all([
      page.waitForRequest('**/api/cancel'),
      page.locator('dialog.ask button[type=submit]').click(),
    ]);
    assert.equal(fleetCancel.postDataJSON().name, 'rpa-server');
    assert.equal(await page.locator('#attention li').filter({hasText: /\bWorker 3\b|\bworker-3\b/}).count(), 1, 'one line per server and cause');
    await page.locator('[data-tile="idle"]').click();
    assert.equal(await page.locator('[data-tile="idle"]').getAttribute('aria-pressed'), 'true');
    assert.equal(await page.locator('.server-card:visible:not([data-rank="3"])').count(), 0);
    await page.locator('[data-tile="all"]').click();
    assert.equal(await page.locator('.server-card:visible').count(), 20);
    assert.equal(await page.locator('#servers.list').count(), width === 390 ? 1 : 0, 'a phone starts with the list');
    await page.locator('#server-search').fill('Operaç');
    assert.equal(await page.locator('.server-card:visible').count(),1);
    await page.locator('#server-search').fill('rpa-server');
    assert.equal(await page.locator('.server-card:visible').count(),1);
    // A server by a job it runs (0.3.9), "/" to get there and Esc to clear.
    await page.locator('#server-search').fill('Robot NF 2');
    assert(await page.locator('.server-card:visible [data-select="rpa-server"]').count() === 1);
    assert.match(await page.locator('#server-shown').textContent(), /^\d+ (of|de) 20$/);
    await page.locator('#server-search').press('Escape');
    assert.equal(await page.locator('#server-search').inputValue(), '');
    assert.equal(await page.locator('#server-shown').isVisible(), false);
    if (width === 1440) {
      await page.locator('#fleet-title').click();
      await page.keyboard.press('/');
      assert(await page.locator('#server-search').evaluate(el => el === document.activeElement), '"/" goes to the search');
    }
    await page.locator('#server-filter').selectOption('attention');
    assert.equal(await page.locator('.server-card:visible:not([data-rank="0"])').count(),0);
    assert.equal(await page.evaluate(() => localStorage.getItem('monitor.filter')), 'attention', 'the filter is kept');
    await page.locator('#servers [data-select="worker-5"]').click();
    assert.match(await page.locator('#detail').textContent(), /Recorrências indisponíveis|Recurring jobs unavailable/);
    assert.match(await page.locator('#ended-table').textContent(), /Histórico indisponível|History unavailable/);
    await page.locator('#server-filter').selectOption('all');
    if (width === 1440) await page.locator('#attention-link').click();
    else await page.locator('#attention').scrollIntoViewIfNeeded();
    await page.waitForFunction(() => document.querySelector('#attention').getBoundingClientRect().top >= 0 &&
      document.querySelector('#attention').getBoundingClientRect().top < innerHeight);
    assert(Number(await page.locator('#attention-count').textContent()) >= 3);
    assert(await page.locator('#attention-items button').count() >= 3);
    await page.locator('#servers [data-select="rpa-server"]').click();
    await page.waitForFunction(() => document.querySelector('#detail').getBoundingClientRect().top >= 0 &&
      document.querySelector('#detail').getBoundingClientRect().top < innerHeight);
    assert.equal(await page.locator('#detail').evaluate(el => el === document.activeElement), true);
    assert.match(await page.locator('[data-repeat-row]').first().textContent(), /Inbox sync/);
    // 0.3.9: Log and Take control on the job's row, on a phone too, without opening its details.
    const runningRow = page.locator('#jobs-card .work-list > li').filter({has: page.locator('[data-screen]')}).first();
    assert(await runningRow.locator('.work-actions [data-screen]').isVisible(), 'Take control without opening the details');
    assert(await runningRow.locator('.work-actions [data-log]').isVisible(), 'Log on a phone too');
    assert.equal(await page.locator(`#jobs-card [data-screen="${startingId}"]`).count(), 0);
    assert.equal(await page.locator('#jobs-card details [data-screen]').count(), 0);
    // Why Start now waits; the next start shown on a phone too.
    assert.match(await page.locator('[data-repeat-row]').filter({hasText: 'Robot NF 1'}).locator('[data-run-repeat]').getAttribute('title'), /ended|terminou/);
    assert.match(await page.locator('[data-repeat-row]').filter({hasText: 'Filing queue X'}).textContent(), /\d{1,2}:\d{2}/);
    if (width === 1440) {
      const size = await page.evaluate(() => ({
        height:document.documentElement.scrollHeight,
        bottom:document.querySelector('#servers').getBoundingClientRect().bottom + scrollY,
      }));
      assert(size.bottom <= 900, JSON.stringify(size));
      assert(size.height <= 2000, JSON.stringify(size));
      const repeatButtons = page.locator('#repeats-card [data-run-repeat], #repeats-card [data-stop-repeat], #repeats-card [data-manage]');
      assert(await repeatButtons.evaluateAll(buttons => buttons.every(button => {
        const rect = button.getBoundingClientRect();
        return rect.width > 0 && rect.height > 0 && rect.left >= 0 && rect.right <= innerWidth;
      })), 'recurring actions fit without horizontal scrolling');
      assert.match(await page.locator('#ended-summary').textContent(), /cancelled|canceladas/);
      // 0.3.11: every action on the server in one row of its own card, and once.
      const actions = page.locator('#server-box .server-actions button');
      assert.equal(new Set(await actions.evaluateAll(all => all.map(b => Math.round(b.getBoundingClientRect().top)))).size, 1);
      for (const action of ['push-server', 'drain', 'upgrade', 'panel="tools-card"', 'panel="server-admin-card"', 'edit', 'share', 'remove']) {
        assert.equal(await page.locator(`#server-box .server-actions [data-${action}]`).count(), 1, action);
      }
      assert.equal(await page.locator('#monitor-secondary :is([data-upgrade], [data-share], [data-remove], #image-pull, #admin-capacity)').count(), 0);
      // One panel at a time; what is typed in it stays across a reading.
      const tools = page.locator('[data-panel="tools-card"]');
      assert.equal(await page.locator('#image-name').isVisible(), false);
      await tools.click();
      await page.locator('#image-name').fill('ghcr.io/example/new:1');
      await page.waitForResponse('**/api/state?*');
      await page.waitForTimeout(100);
      assert.equal(await page.locator('#image-name').inputValue(), 'ghcr.io/example/new:1');
      assert.equal(await tools.getAttribute('aria-expanded'), 'true');
      await page.locator('[data-panel="server-admin-card"]').click();
      assert.equal(await page.locator('#image-name').isVisible(), false);
      assert(await page.locator('#admin-cleanup').isVisible());
      await page.locator('[data-panel="server-admin-card"]').click();
      assert.equal(await page.locator('#admin-cleanup').isVisible(), false);
      assert.equal(await page.locator('[data-panel="server-admin-card"]').getAttribute('aria-expanded'), 'false');
      await page.locator('#ended-card summary').click();
      // 0.3.11: runs under a minute stay out of the list until asked for.
      assert.equal(await page.locator('#ended-table').getByText('short-').count(), 0);
      assert.match(await page.locator('#ended-hidden').textContent(), /3 (under 60 s hidden, 2|de menos de 60 s escondida\(s\), 2)/);
      assert.equal(await page.locator('#ended-table tbody tr').count(), 20, 'the short ones do not use up the rows');
      await page.locator('#ended-search').fill('short-no-start');
      assert.match(await page.locator('#ended-hidden').textContent(), /^1 .*1 /);
      await page.locator('[data-ended-short]').click();
      assert.equal(await page.locator('#ended-table tbody tr').count(), 1);
      assert.equal(await page.locator('#ended-hidden').isVisible(), false);
      assert.equal(await page.evaluate(() => localStorage.getItem('monitor.ended.short')), '1');
      await page.locator('#ended-short').uncheck();
      await page.locator('#ended-search').fill('');
      await page.locator('#ended-table [data-sort="ended:ended_at"]').click();
      assert.equal(await page.locator('#ended-table th[aria-sort="ascending"]').count(), 1);
      assert.equal(await page.locator('button[aria-sort]').count(), 0);
      assert.equal(await page.locator('th').evaluateAll(headers => headers.filter(th => !th.textContent.trim()).length), 0);
      await page.locator('#ended-card summary').click();
      // Observe a new snapshot reorder and then confirm focus is still on the same worker.
      await page.locator('#servers [data-select="worker-1"]').focus();
      revision++;
      await page.locator('#servers [data-select="worker-4"]').getByText(`Worker 4 · ${revision}`).waitFor();
      assert(await page.locator('#servers [data-select="worker-1"]').evaluate(el => el === document.activeElement));
      await page.locator('[data-view="list"]').click();
      assert.equal(await page.locator('#servers.list .server-card').count(), 20);
      assert.equal(await page.evaluate(() => localStorage.getItem('monitor.view')), 'list');
      await page.locator('[data-view="cards"]').click();
      assert.equal(await page.locator('#servers.list').count(), 0);
    }
    const repeat = page.locator('[data-repeat-row]').first();
    await repeat.locator('[data-run-repeat]').click();
    const [started] = await Promise.all([
      page.waitForRequest('**/api/repeats/run'),
      page.locator('dialog.ask button[type=submit]').click(),
    ]);
    assert.equal(started.postDataJSON().name, 'rpa-server');

    const pause = page.locator('#detail [data-drain="true"]');
    const cancel = page.locator('#active-work [data-cancel]').first();
    const push = page.locator('#detail [data-push-server]');
    if (width === 390) {
      for (const action of [pause, cancel, push]) {
        const box = await action.boundingBox();
        assert(box && box.height >= 44 && box.x >= 0 && box.x + box.width <= width, JSON.stringify(box));
      }
    }
    await pause.click();
    const [paused] = await Promise.all([
      page.waitForRequest('**/api/drain'),
      page.locator('dialog.ask button[type=submit]').click(),
    ]);
    assert.deepEqual(paused.postDataJSON(), {name:'rpa-server',draining:true});
    await cancel.click();
    const [cancelled] = await Promise.all([
      page.waitForRequest('**/api/cancel'),
      page.locator('dialog.ask button[type=submit]').click(),
    ]);
    assert.equal(cancelled.postDataJSON().name, 'rpa-server');
    assert.equal(await page.locator('#servers [data-push-server]').count(), 0, 'pushing starts from the chosen server');

    await openPush(page, 'rpa-server');
    assert.match(await page.locator('#push-target').textContent(), /Operações/);
    assert.deepEqual(JSON.parse(await page.locator('#push-request').inputValue()), {});
    await page.locator('#push-send').click();
    assert.match(await page.locator('#push-result').textContent(), /Choose a template|Escolha um modelo/);
    assert.equal(targets.length, 0);
    await page.locator('#tpl-list').selectOption('Queue');
    await page.locator('#tpl-load').click();
    await page.locator('#push-send').click();
    const confirm = page.locator('dialog.ask');
    assert.match(await confirm.textContent(), /runs jobs|executa tarefas/);
    assert.match(await confirm.textContent(), /Operações/);
    assert.equal(targets.length, 0);
    await confirm.locator('button[type=submit]').click();
    await page.locator('#push-result p.ok').waitFor();
    assert.equal(targets[0].name, 'rpa-server');
    await page.locator('#servers [data-select="office-box"]').click();
    assert.equal(await page.locator('#fleet-work').count(), 0);
    await page.locator('#detail [data-whole-fleet]').click();
    await page.locator('#fleet-work').waitFor();
    await page.locator('#servers [data-select="office-box"]').click();
    assert.equal(await page.locator('#push-result').textContent(), '');
    assert.equal(await page.locator('#push-track').textContent(), '');
    assert.equal(await page.locator('#push-card').evaluate(el => el.open), false);
    if (width === 1440) {
      await openPush(page, 'rpa-server');
      await page.locator('#tpl-list').selectOption('Queue');
      await page.locator('#tpl-load').click();
      holdReply = true;
      await page.locator('#push-send').click();
      await confirm.locator('button[type=submit]').click();
      await pushed;
      holdReply = false;
      await openPush(page, 'office-box');
      assert.equal(await page.locator('#push-send').isEnabled(), true);
      assert.equal(await page.locator('#push-result').textContent(), '');
      await page.locator('#tpl-list').selectOption('Queue');
      await page.locator('#tpl-load').click();
      await page.locator('#push-send').click();
      await confirm.locator('button[type=submit]').click();
      await page.locator('#push-result p.ok').waitFor();
      assert.deepEqual(targets.map(t => t.name), ['rpa-server', 'rpa-server', 'office-box']);
      const current = await page.locator('#push-result').textContent();
      const previous = page.waitForEvent('requestfinished', req => req.url().endsWith('/api/push') && req.postDataJSON().name === 'rpa-server');
      releasePush();
      await previous;
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      assert.equal(await page.locator('#push-result').textContent(), current);
    }
    if (axe) {
      await page.addScriptTag({path:axe});
      const critical = await page.evaluate(async () => (await axe.run()).violations.filter(v => v.impact === 'critical').map(v => v.id));
      assert.deepEqual(critical, []);
    }
    assert.deepEqual(errors, []);
  } finally { await page.unrouteAll({behavior:'ignoreErrors'}); await context.close(); }
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined });
  try {
    for (const lang of ['en','pt']) {
      const context = await browser.newContext({viewport:{width:1440,height:900}});
      await context.addInitScript((lang) => {
        localStorage.setItem('monitor.lang',lang);
        localStorage.setItem('monitor.selected','rpa-server');
      },lang);
      const page = await context.newPage();
      const errors = [];
      page.on('pageerror', (error) => { errors.push(error.message); console.error(error.stack); });
      let stops = 0, probes = 0, reads = 0, readServer = null;
      let releaseStop, stopStarted;
      const stopReceived = new Promise(resolve=>{ stopStarted=resolve; });
      const release = new Promise(resolve=>{ releaseStop=resolve; });
      await page.route('**/api/repeats/stop',async route=>{stops++;stopStarted();await release;await route.fulfill({status:502,contentType:'text/html',body:'<html>Cloudflare 502 diagnostic stack</html>'});});
      await page.route('**/api/repeats/check',route=>{readServer=route.request().postDataJSON().name;return route.fulfill({json:{ok:true,repeat_removed:true,job_ended:true}});});
      await page.route('**/api/env/check',async route=>{probes++;await route.fulfill({json:{ok:true,id:'a'.repeat(32),state:'pending'}});});
      await page.route('**/api/env/result',async route=>{ reads++;
        if (reads === 1) await route.fulfill({status:502,contentType:'text/html',body:'<html>temporary proxy failure</html>'});
        else await route.fulfill({json:{ok:true,state:'complete',variables:[{name:'API_KEY',state:'equal'}]}});
      });
      let windowsTemp = false, troubled = false, updates = [], cleaned = [];
      await page.route('**/api/state?*', async route => {
        const response = await route.fetch({url: wholeUrl(route)});
        const snapshot = await response.json();
        const server = snapshot.servers.find(entry => entry.name === 'rpa-server');
        if (server?.health) server.health.capacity_admin = true;
        if (windowsTemp && server?.health) server.health.machine.maintenance = {temp_days:3, last_attempt:{at:1700000000, status:'success',
          temp:{status:'success', removed:1340, freed_bytes:8.2 * 2 ** 30, in_use:12}}};
        if (troubled && server?.health) {
          snapshot.latest = '99.1.0';
          snapshot.updates = updates;
          server.health.slots_used = 2; server.health.version = '0.3.14';
          snapshot.servers = [server];
          snapshot.servers.push({...server, name:'spare-server', display_name:'', health:{...server.health, slots_used:0}});
          Object.assign(server.health, {upgrade_failed_at:1700000000, upgrade_failed_why:'SHA256SUMS <b>does not</b> match'});
          server.health.machine.profile = 'server';
          snapshot.observe.findings = [{key:'s:disk', code:'OBSERVE_DISK_RUNNING_OUT', severity:'warning', server:'rpa-server', since:1700000000, evidence:{}, hint:'x', acknowledged:false}];
        }
        await route.fulfill({response, json:snapshot});
      });
      await page.goto(URL);
      await page.waitForSelector('#jobs-card');
      assert.equal(await page.locator('link[rel=icon]').getAttribute('href'),'/favicon.svg');
      const icon=await context.request.get((process.env.URL || 'http://127.0.0.1:18795')+'/favicon.svg');
      assert.equal(icon.status(),200); assert.match(icon.headers()['content-type'],/image\/svg\+xml/);
      assert.match(await icon.text(),/<svg/);
      await page.locator('#automations-card > summary').click();
      await page.locator('#more-card > summary').click();
      await page.waitForFunction(()=>localStorage.getItem('monitor.open.more-card')==='1');
      await page.reload();
      await page.waitForSelector('#jobs-card');
      assert(await page.locator('#more-card').evaluate(e=>e.open));
      assert(await page.locator('#automations-card').evaluate(e=>e.open));
      await page.locator('[data-edit="rpa-server"]').first().click();
      await page.locator('input[name=display_name]').fill('Operações RPA');
      await page.locator('#form-save').click();
      await page.locator('#servers [data-select="rpa-server"]').getByText('Operações RPA').waitFor();
      await page.reload();
      await page.locator('#servers [data-select="rpa-server"]').getByText('Operações RPA').waitFor();
      let slotWrites = 0;
      let changedSlotOperation;
      let weekly = false;
      let cleanups = 0;
      await page.route('**/api/server-admin', async route => {
        const {name, binding, command} = route.request().postDataJSON();
        assert.equal(name, cleaned.length ? cleaned.shift() : 'rpa-server');
        assert.ok(binding);
        if (command.action === 'checks') return route.fulfill({json:{ok:true, answer:{
          capacity:{effective_max_slots:4, local_max_slots:8, revision:2},
          checks:{docker_available:true, memory_available_bytes:1024},
          worker:weekly ? {status:'healthy',maintenance:{last_success:1700000000},history:[{at:1700000000,status:'success',containers:2,images:0,logs:1,errors:0,freed_bytes:42},{at:1699990000,status:'success',trigger:'low_disk',containers:0,images:3,untagged:5,logs:0,errors:0,freed_bytes:42}],
            cuts:[{at:1700000000,container:'acme-gateway',image:'example/gateway:1',before_bytes:3 * 2 ** 30,freed_bytes:3 * 2 ** 30,kept:true}],
            week:{coverage_percent:94,slots_peak:4,no_slots:5,completed:12,application_failures:1,oom_killed:0,timeouts:0,decision:'KEEP_CURRENT'}} : undefined,
          recommendation:{sample_size:10,suggested_max_slots:6}
        }}});
        if (command.action === 'slots') {
          slotWrites++;
          assert.equal(command.max_slots, 6);
          assert.equal(command.revision, 2);
          changedSlotOperation = command.operation_id;
          return route.fulfill({status:502,contentType:'text/html',body:'<html>reply lost</html>'});
        }
        if (command.action === 'history') {
          if (!command.operation_id) return route.fulfill({json:{ok:true, answer:{changes:[]}}});
          assert.equal(command.operation_id, changedSlotOperation);
          return route.fulfill({json:{ok:true, answer:{changes:[{operation_id:changedSlotOperation}]}}});
        }
        assert.equal(command.action, 'cleanup');
        cleanups++;
        if (cleanups > 1) return route.fulfill({json:{ok:true,answer:{status:'success',errors:0,freed_bytes:42,temp:{status:'running',removed:0,freed_bytes:0,in_use:0}}}});
        return route.fulfill({json:{ok:false,status:409,answer:{code:'JOBS_RUNNING'}}});
      });
      await page.locator('[data-panel="server-admin-card"]').click();
      await page.locator('#admin-checks').click();
      await page.locator('#server-admin-result').getByText(/Suggested capacity: 6|Capacidade sugerida: 6/).waitFor();
      weekly = true;
      await page.locator('#admin-checks').click();
      await page.locator('#server-admin-result').getByText(/94%/).waitFor();
      await page.locator('#server-admin-result summary').first().click();
      await page.locator('#server-admin-result').getByText(/2 cont/).waitFor();
      await page.locator('#server-admin-result').getByText(/5 (old image copies|cópias antigas de imagem)/).waitFor();
      await page.locator('#server-admin-result summary').last().click();
      await page.locator('#server-admin-result').getByText(/acme-gateway/).waitFor();
      assert.doesNotMatch(await page.locator('#server-admin-result').innerText(), /Suggested capacity|Capacidade sugerida/);
      // A server before 0.4.9: its slots alone; the reply lost, asked for once.
      await page.locator('#admin-capacity').click();
      assert.equal(await page.locator('#capacity-job').count(), 0);
      await page.locator('#capacity-slots').fill('6');
      await page.locator('#capacity-form [type=submit]').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.locator('#server-admin-result').getByText(/Capacity saved|Capacidade salva/).waitFor();
      assert.equal(slotWrites, 1);
      await page.locator('#admin-cleanup').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.locator('#server-admin-result').getByText(/still running|ainda está executando/).waitFor();
      assert.equal(cleanups, 1);
      // A Windows server's temporary folders: said before, and how it went after.
      windowsTemp = true;
      await page.locator('#server-admin-temp').getByText(/1340/).waitFor();
      assert.match(await page.locator('#server-admin-temp').innerText(), /8[.,]2 G.*1340.*12/);
      await page.locator('#admin-cleanup').click();
      assert.match(await page.locator('dialog.ask').innerText(), /3 (days|dias)/);
      await page.locator('dialog.ask button[type=submit]').click();
      await page.locator('#server-admin-result').getByText(/in the background|em segundo plano/).waitFor();
      assert.equal(cleanups, 2);
      if (process.env.SHOT) await page.locator('#server-admin-card').screenshot({path:process.env.SHOT});
      windowsTemp = false;
      // 0.3.15: a newer release, why an update failed, and the cleanup from the disk's line.
      assert(await page.locator('#monitor-update').isHidden());
      troubled = true;
      await page.locator('#monitor-update').getByText(/99\.1\.0/).waitFor();
      assert.match(await page.locator('[data-upgrade]').innerText(), /99\.1\.0/);
      assert.equal(await page.locator('#upgrade-why').innerText(), 'SHA256SUMS <b>does not</b> match');
      await page.locator('#attention [data-cleanup="rpa-server"]').click();
      await Promise.all([page.waitForResponse('**/api/server-admin'), page.locator('dialog.ask button[type=submit]').click()]);
      assert.equal(cleanups, 3);
      // 0.3.15: a busy one is updated when it empties; all, one at a time; and every cleanup.
      const asked = [];
      await page.route('**/api/rollout', route => { asked.push(route.request().postDataJSON().names); return route.fulfill({json:{ok:true}}); });
      await page.route('**/api/rollout/stop', route => { asked.push('stop'); return route.fulfill({json:{ok:true}}); });
      assert(await page.locator('#updates').isHidden());
      await page.locator('[data-upgrade]').click();
      assert.match(await page.locator('dialog.ask').innerText(), /2 (job|tarefa)/);
      await page.locator('dialog.ask button[type=submit]').click();
      await page.locator('#update-all').click();
      assert.match(await page.locator('dialog.ask').innerText(), /99\.1\.0/);
      assert.equal((await page.locator('dialog.ask pre').innerText()).split('\n').length, 2);
      await page.locator('dialog.ask button[type=submit]').click();
      await page.waitForFunction(() => !document.querySelector('dialog.ask'));
      assert.deepEqual(asked, [['rpa-server'], ['spare-server', 'rpa-server']]);
      updates = [{server:'rpa-server', phase:'emptying', since:1700000000, paused:true}, {server:'spare-server', phase:'queued', since:1700000000}];
      await page.locator('#updates-list').getByText(/waiting for its jobs|esperando as tarefas/).waitFor();
      assert(await page.locator('#update-all').isHidden());
      await Promise.all([page.waitForResponse('**/api/rollout/stop'), page.locator('#updates-stop').click()]);
      updates = [{server:'rpa-server', phase:'failed', since:1700000000, why:'<i>disk</i> full'}, {server:'spare-server', phase:'left', since:1700000000}];
      await page.locator('#updates-list').getByText('<i>disk</i> full').waitFor();
      updates = [];
      await page.locator('#updates').waitFor({state:'hidden'});
      const before = cleanups;
      cleaned = ['rpa-server', 'spare-server'];
      await page.locator('#clean-all').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.locator('#clean-all-result').getByText(/^(Cleaned|Limpos): 2/).waitFor();
      assert.equal(cleanups, before + 2);
      troubled = false;
      await page.locator('#monitor-update').waitFor({state:'hidden'});
      await page.locator('#fleet-filter').fill('queue-x');
      assert.equal(await page.locator('#fleet-list tbody tr').count(),1);
      const definition={schema_version:1,image:'alpine',repeat:{after_secs:300},required_env:['API_KEY'],job_key:'queue-x'};
      let edits=0;
      await page.route('**/api/automations/manage',route=>{
        const {name,id,edit}=route.request().postDataJSON();
        assert.equal(name,'rpa-server');
        if(edit){
          edits++;assert.deepEqual(edit,{revision:1,paused:true});
          return route.fulfill({json:{ok:true,data:{id,revision:2}}});
        }
        return route.fulfill({json:{ok:true,data:{id,revision:1,paused:false,definition,history:{runs_24h:5,recent:[]}}}});
      });
      await page.locator('[data-fleet]').first().click();
      await page.locator('#auto-pause').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.locator('#automation-dialog').waitFor({state:'hidden'});
      assert.equal(edits,1);
      await page.route('**/api/images/state',route=>route.fulfill({json:{ok:true,answer:{state:'ready'}}}));
      await page.locator('#fleet-file').setInputFiles({name:'task.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(definition))});
      await page.locator('#auto-target').selectOption('office-box');
      await page.locator('#auto-copy').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.locator('#push-request').waitFor();
      assert.deepEqual(JSON.parse(await page.locator('#push-request').inputValue()).env,{API_KEY:''});
      assert.deepEqual(JSON.parse(await page.locator('#required-env').inputValue()),{API_KEY:false});
      await page.locator('#push-card > summary').click();
      await page.locator('[data-select="rpa-server"]').first().click();
      await page.locator('#automations-card > summary').click();
      const search=page.locator('#repeat-search');
      await search.fill('definitely-no-task');
      assert.equal(await page.locator('[data-repeat-row]:visible').count(),0);
      await search.focus();
      await page.waitForResponse('**/api/state?*');
      await page.waitForFunction(() => document.activeElement?.id === 'repeat-search');
      assert.equal(await search.inputValue(),'definitely-no-task');
      assert(await search.evaluate(el=>el===document.activeElement));
      await search.fill('');
      let metadata={id:await page.locator('[data-edit-repeat]').first().getAttribute('data-edit-repeat'),revision:0,edit_id:null,names:['API_KEY','KEEP','OLD']};
      let saves=0, submitted;
      const secret=' \r\n"ação🔑\\$= ';
      const metaReply=()=>({ok:true,environment:metadata,binding:'stable-target',server_url:'http://127.0.0.1:18905'});
      await page.route('**/api/repeats/environment',route=>route.fulfill({json:metaReply()}));
      await page.route('**/api/repeats/environment/save',async route=>{
        saves++; submitted=route.request().postDataJSON();
        assert.equal(submitted.binding,'stable-target');
        if(saves===1) {
          metadata={...metadata,revision:1,edit_id:submitted.patch.edit_id,names:['API_KEY','EMPTY','KEEP']};
          await route.fulfill({status:502,contentType:'text/html',body:'<html>lost reply after applying update</html>'});
        } else {
          metadata={...metadata,revision:2,edit_id:'another-editor'};
          await route.fulfill({status:409,json:{ok:false,code:'REPEAT_ENV_CONFLICT',error:'revision conflict'}});
        }
      });
      await page.locator('[data-edit-repeat]').first().click();
      await page.locator('#repeat-env-rows [data-name="API_KEY"]').waitFor();
      const row=n=>page.locator(`#repeat-env-rows [data-name="${n}"]`);
      assert.equal(await row('KEEP').locator('select').inputValue(),'keep');
      assert.equal(await row('KEEP').locator('textarea').inputValue(),'');
      assert(await row('KEEP').locator('textarea').isDisabled());
      await row('API_KEY').locator('select').selectOption('set');
      await row('API_KEY').locator('[data-json]').check();
      await row('API_KEY').locator('textarea').fill(JSON.stringify(secret));
      await row('OLD').locator('select').selectOption('remove');
      await page.locator('#repeat-env-name').fill('EMPTY');
      await page.locator('#repeat-env-add').click();
      await page.locator('#repeat-env-save').click();
      const preview=await page.locator('dialog.ask').textContent();
      assert(!preview.includes('ação') && !preview.includes('literal'), 'preview contains only names');
      assert(await row('API_KEY').locator('select').isDisabled());
      await page.locator('dialog.ask button[type=submit]').click();
      await page.waitForFunction(()=>/Revision 1 saved|Revisão 1 salva/.test(document.getElementById('repeat-env-note').textContent));
      assert.equal(saves,1,'lost reply must only be followed by a read');
      assert.deepEqual(submitted.patch.set,{API_KEY:secret,EMPTY:''});
      assert.deepEqual(submitted.patch.remove,['OLD']);
      assert.equal(await row('API_KEY').locator('textarea').inputValue(),'','saved drafts are cleared');
      await row('API_KEY').locator('select').selectOption('set');
      await row('API_KEY').locator('textarea').fill('competing-value');
      await page.locator('#repeat-env-save').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.waitForFunction(()=>/Another edit|Outra edição/.test(document.getElementById('repeat-env-note').textContent));
      assert.equal(saves,2,'conflict must never overwrite or auto-resubmit');
      assert(await page.locator('#repeat-env-save').isDisabled());
      await page.locator('#repeat-env-reload').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.waitForFunction(()=>!document.getElementById('repeat-env-save').disabled);
      assert.equal(await row('API_KEY').locator('textarea').inputValue(),'');
      await page.locator('#repeat-env-close').click();
      // 0.3.8: the rest of the request, from the repeat's row, applied now.
      metadata={...metadata,revision:3,edit_id:'another-editor',request:{image:'ghcr.io/example/rpa-worker:2.4',timeout_secs:600,
        cpu:null,memory:'1g',shm:null,concurrency_key:'acme',command_args:2,callback:true}};
      let fixed;
      await page.unroute('**/api/repeats/environment/save');
      await page.route('**/api/repeats/environment/save',async route=>{
        fixed=route.request().postDataJSON();
        metadata={...metadata,revision:4,edit_id:fixed.patch.edit_id,request:{...metadata.request,image:fixed.patch.request.image,command_args:null},run:'restarted'};
        await route.fulfill({json:metaReply()});
      });
      await page.locator('[data-edit-repeat]').first().click();
      await page.locator('#repeat-req').waitFor();
      assert.equal(await page.locator('#repeat-req-image').inputValue(),'ghcr.io/example/rpa-worker:2.4');
      assert.match(await page.locator('#repeat-req-command-now').textContent(),/2/);
      assert(await page.locator('#repeat-req-command').isDisabled(),'the command is never shown, only replaced');
      await page.locator('#repeat-req-image').fill('ghcr.io/example/rpa-worker:2.5');
      // 0.4.13: what was understood of a size, and one that says nothing
      // stops here, in the page's language, before anything is sent.
      const memory = page.locator('#repeat-req-memory'), held = await memory.inputValue();
      await memory.fill('1,7');
      assert.match(await page.locator('#repeat-req-memory-is').innerText(), /^= 1[.,]7 GiB$/);
      await memory.fill('2048');
      await page.locator('#repeat-env-save').click();
      assert.match(await page.locator('#repeat-env-note').innerText(), /1[.,]7g/);
      await memory.fill(held);
      assert.equal(await page.locator('#repeat-req-memory-is.bad').count(), 0);
      await page.locator('#repeat-req-command-mode').selectOption('remove');
      await page.locator('[name=repeat-apply][value=now]').check();
      await page.locator('#repeat-env-save').click();
      const confirmNow=await page.locator('dialog.ask').textContent();
      assert.match(confirmNow,/rpa-worker:2\.4 → ghcr\.io\/example\/rpa-worker:2\.5/);
      assert.match(confirmNow,/launcher_kill/);
      await page.locator('dialog.ask button[type=submit]').click();
      await page.waitForFunction(()=>/Revision 4 saved: the run|Revisão 4 salva: a execução/.test(document.getElementById('repeat-env-note').textContent));
      assert.deepEqual(fixed.patch.request,{image:'ghcr.io/example/rpa-worker:2.5',command:null});
      assert.equal(fixed.patch.apply,'now');
      assert.equal(fixed.patch.set,undefined,'nothing of the environment is sent unasked');
      await page.locator('#repeat-env-close').click();
      // 0.3.11: a server that gives the values. What is untouched is not sent.
      const crlf='a\r\nb';
      metadata={...metadata,revision:5,names:['CRLF','DROP','LINES','PASS','URL'],
        env:{CRLF:crlf,DROP:'gone',LINES:'one\ntwo ação',PASS:'{{kv.PORTAL}}',URL:'https://old.example/'}};
      let edited;
      await page.unroute('**/api/repeats/environment/save');
      await page.route('**/api/repeats/environment/save',async route=>{
        edited=route.request().postDataJSON();
        const {env:_,...reply}={...metadata,revision:6,edit_id:edited.patch.edit_id,run:'next',names:['CRLF','LINES','NEW','PASS','URL']};
        await route.fulfill({json:{...metaReply(),environment:reply}});
        const env={...metadata.env,...edited.patch.set}; delete env.DROP;
        metadata={...reply,env};
      });
      await page.locator('[data-edit-repeat]').first().click();
      await row('PASS').waitFor();
      const value=n=>row(n).locator('textarea').inputValue();
      assert.equal(await value('PASS'),'{{kv.PORTAL}}');
      assert.equal(await value('LINES'),'one\ntwo ação');
      assert.equal(await value('CRLF'),JSON.stringify(crlf),'line ends a field would lose show as JSON');
      assert(await row('CRLF').locator('[data-json]').isChecked());
      assert.equal(await page.locator('#repeat-env-rows select').count(),0);
      await page.locator('#repeat-env-save').click();
      assert.equal(await page.locator('dialog.ask').count(),0,'opened and saved untouched: nothing to send');
      await row('URL').locator('textarea').fill('https://new.example/');
      await row('LINES').locator('textarea').fill('x');
      await row('LINES').locator('textarea').fill('one\ntwo ação');
      await row('DROP').locator('[data-env-drop]').click();
      await row('PASS').locator('[data-env-drop]').click();
      await row('PASS').locator('[data-env-drop]').click();
      await page.locator('#repeat-env-name').fill('NEW');
      await page.locator('#repeat-env-add').click();
      await row('NEW').locator('textarea').fill('{{kv.PORTAL}}');
      await page.locator('#repeat-env-save').click();
      const said=await page.locator('dialog.ask pre').textContent();
      assert.match(said,/URL: https:\/\/old\.example\/ → https:\/\/new\.example\//);
      assert(!/LINES|PASS|CRLF/.test(said),said);
      await page.locator('dialog.ask button[type=submit]').click();
      await page.waitForFunction(()=>/Revision 6 saved|Revisão 6 salva/.test(document.getElementById('repeat-env-note').textContent));
      assert.deepEqual(edited.patch.set,{URL:'https://new.example/',NEW:'{{kv.PORTAL}}'});
      assert.deepEqual(edited.patch.remove,['DROP']);
      assert.equal(await value('URL'),'https://new.example/','the values are there again after a save');
      assert.equal(await row('DROP').count(),0);
      // The X of every dialog does what its Close does, and takes no focus.
      const x=page.locator('#repeat-env-dialog > .dialog-x');
      await page.locator('#repeat-env-dialog').evaluate(d=>d.scrollTo(0,d.scrollHeight));
      const box=await x.boundingBox(), whole=await page.locator('#repeat-env-dialog').boundingBox();
      assert(box.x+box.width>whole.x+whole.width-30 && box.y<whole.y+40,JSON.stringify([box,whole]));
      await x.click();
      assert.equal(await page.locator('#repeat-env-dialog').isVisible(),false);
      // The values leave the page with the dialog.
      await page.waitForFunction(()=>!document.getElementById('repeat-env-rows').children.length);
      await page.locator('#detail [data-edit]').click();
      assert.equal(await page.evaluate(()=>document.activeElement.name),'name','the first field keeps the focus');
      await page.locator('#server-form [name=token]').fill('typed');
      await page.locator('#form-dialog > .dialog-x').click();
      // As Cancel does; a dialog's close event comes a task after the click.
      await page.waitForFunction(()=>document.querySelector('#server-form [name=token]').value==='');
      await page.locator('#detail [data-remove]').click();
      await page.locator('dialog.ask > .dialog-x').click();
      await page.locator('dialog.ask').waitFor({state:'detached'});
      assert.equal(await page.locator('#servers [data-select="rpa-server"]').count(),1,'the X never confirms');
      const stop = page.locator('[data-stop-repeat]').first();
      await stop.click();
      // 0.4.7: what cannot be taken back waits for its name.
      const typed = page.locator('dialog.ask input[data-typed]');
      assert.equal(await page.locator('dialog.ask button[type=submit]').isDisabled(), true);
      await typed.fill(await typed.getAttribute('data-typed'));
      await page.locator('dialog.ask button[type=submit]').click();
      await stopReceived;
      // Switching cards while DELETE is in flight must not reconcile another server.
      await page.locator('[data-select="office-box"]').first().click();
      releaseStop();
      await page.waitForFunction(()=>[...document.querySelectorAll('.toast')].some(e=>/Repeat removed and its execution ended|Repetição removida e execução encerrada/.test(e.textContent)));
      const toast=await page.locator('.toast').last().textContent();
      assert(!toast.includes('<html>') && !toast.includes('diagnostic stack'));
      assert.equal(stops,1);
      assert.equal(readServer,"rpa-server");
      await page.locator('#push-card > summary').click();
      await page.locator('#push-request').fill(JSON.stringify({image:'python:3-alpine',env:{API_KEY:'{{kv.KEY}}'}}));
      await page.locator('#env-check').click();
      await page.locator('dialog.ask button[type=submit]').click();
      await page.waitForFunction(()=>document.getElementById('env-check-result').textContent.includes('HTTP_INVALID_RESPONSE'));
      await page.locator('#env-check-read').click();
      await page.waitForFunction(()=>/API_KEY: (identical|idêntico)/.test(document.getElementById('env-check-result').textContent));
      assert.equal(probes,1);
      assert.equal(errors.length,0,errors.join('\n'));
      await page.unrouteAll({behavior:'ignoreErrors'});
      await context.close();
      for (const width of [1440, 390]) await checkFleet(browser, lang, width);
      console.log(`PASS: ${lang} UI: favicon, filtering, exact env edits, 502 reconciliation and conflicts; cancellation and diagnostics; no JS errors`);
    }
  } finally { await browser.close(); }
})().catch(error=>{console.error(error);process.exitCode=1;});
