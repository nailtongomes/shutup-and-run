// The capacity of a server (0.4.9), in a real browser, in both languages, on
// a desktop and a phone: what each task used, what is set beside what would
// serve better, how many fit before saving, an edit, a refusal and the undo.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {URL, SHOTS} = process.env;
const GIB = 1024 ** 3, MIB = 1024 ** 2;

/** A 6 GiB server as it answers: 4 slots, and room for two at the limit. */
function server() {
  const config = {max_slots:4, max_job_memory_bytes:1.5 * GIB, min_free_memory_bytes:GIB};
  const total = 6 * GIB, sent = [], changes = [];
  let now = {...config}, revision = 0, refuse = null;
  const task = (image, label, runs, peak, wanted, more = {}) => ({image, repeat_id:null, label, runs, measured:runs, memory_peak_bytes:peak,
    oom_killed:0, named_bytes:null, wanted_bytes:wanted, reserved_bytes:Math.min(wanted ?? now.max_job_memory_bytes, now.max_job_memory_bytes), ...more});
  const checks = () => {
    const tasks = [
      task('ghcr.io/example/rpa-worker:2.4', 'Robot <b>NF</b> 1', 42, 700 * MIB, 896 * MIB),
      task('ghcr.io/example/rpa-worker:2.4', 'Portal B', 18, 1500 * MIB, null, {oom_killed:2}),
      task('ghcr.io/example/reports:1.8', null, 1, 300 * MIB, null),
      task('ghcr.io/example/scraper:3.1', 'Prices', 9, 200 * MIB, 512 * MIB, {named_bytes:512 * MIB, reserved_bytes:512 * MIB}),
    ];
    const best = now.max_job_memory_bytes === 2 * GIB;
    return {
      capacity:{effective_max_slots:now.max_slots, configured_max_slots:config.max_slots, local_max_slots:256, revision, used:2, free:2, draining:false,
        repeats_waiting:0, max_jobs_per_key:2, max_starting:null, max_job_cpus:1,
        max_job_memory_bytes:now.max_job_memory_bytes, configured_max_job_memory_bytes:config.max_job_memory_bytes,
        min_free_memory_bytes:now.min_free_memory_bytes, configured_min_free_memory_bytes:config.min_free_memory_bytes,
        default_min_free_memory_bytes:GIB, memory_total_bytes:total, least_job_memory_bytes:128 * MIB, least_free_memory_bytes:256 * MIB},
      checks:{docker_available:true, cpus:4, memory_available_bytes:3 * GIB},
      recommendation:{sample_size:60, suggested_max_slots:null, memory_peak_bytes:1500 * MIB},
      worker:{status:'healthy', findings:[], history:[], week:{slots_peak:2, memory_refusals:37, oom_killed:2, memory_min_bytes:1.4 * GIB}},
      tasks, fit:{min:3, max:4},
      suggestion:{max_slots:4, max_job_memory_bytes:2 * GIB, min_free_memory_bytes:now.min_free_memory_bytes, fit:{min:2, max:4}, reasons:best ? [] : ['RAISE_MEMORY_OOM']},
    };
  };
  const answer = (command) => {
    if (command.action === 'checks') return {ok:true, answer:checks()};
    if (command.action === 'history') return {ok:true, answer:{changes:[...changes].reverse()}};
    assert.equal(command.action, 'slots');
    sent.push(command);
    if (refuse) return {ok:false, status:refuse.status, answer:{code:refuse.code}};
    assert.equal(command.revision, revision);
    const next = {max_slots:command.max_slots, max_job_memory_bytes:command.max_job_memory_bytes, min_free_memory_bytes:command.min_free_memory_bytes};
    const change = {revision:++revision, operation_id:command.operation_id, at:1700000000 + revision, previous:now.max_slots,
      previous_max_job_memory_bytes:now.max_job_memory_bytes, previous_min_free_memory_bytes:now.min_free_memory_bytes, ...next};
    now = next;
    changes.push(change);
    return {ok:true, answer:{change}};
  };
  return {answer, sent, refuse:(r) => { refuse = r; }};
}

async function check(browser, lang, width) {
  const context = await browser.newContext({viewport:{width, height:900}, reducedMotion:'reduce', deviceScaleFactor:SHOTS ? 2 : 1});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await page.addInitScript(l => { localStorage.setItem('monitor.lang', l); localStorage.setItem('monitor.selected', 'rpa-server'); }, lang);
  const fake = server();
  await page.route('**/api/server-admin', route => route.fulfill({json:fake.answer(route.request().postDataJSON().command)}));
  await page.route('**/api/state?*', async route => {
    const response = await route.fetch({url:route.request().url().replace(/&since=\w+/, '')});
    const state = await response.json();
    const health = state.servers.find(x => x.name === 'rpa-server').health;
    health.capacity_admin = true;
    health.own_use = {service:{memory_bytes:18 * MIB, cpu_cores:0.01, memory_peak_bytes:41 * MIB}, remote:null, screens_open:0, last_screen:null};
    Object.assign(health.machine, {jobs_fit:{min:2, max:2}, memory_reserved_bytes:3 * GIB, memory_for_jobs_bytes:5 * GIB});
    await route.fulfill({json:state});
  });
  const say = (en, pt) => lang === 'pt' ? pt : en;
  const view = page.locator('#capacity-view');
  const fit = page.locator('#capacity-fit');
  const ok = page.locator('dialog.ask button[type=submit]');
  await page.goto(URL + '/');

  // The slots' tile says what holds them back, and leads there.
  const why = page.locator('#detail [data-capacity]');
  await page.locator('#detail .tiles').getByText(say('The memory takes only 2 at once.', 'A memória só dá para 2 ao mesmo tempo.')).waitFor();
  await page.locator('#detail .tiles').getByText(say('Reserved for tasks: 3.0 GiB of 5.0 GiB', 'Reservada para tarefas: 3.0 GiB de 5.0 GiB')).waitFor();
  await why.click();
  await view.waitFor();
  assert(await page.locator('#server-admin-card').evaluate(d => d.open));
  // The machine's details are the next card, always in sight.
  assert(await page.locator('#more-card > summary').isVisible());
  assert.equal(await page.locator('#more-card').evaluate(e => e.previousElementSibling.id), 'server-admin-card');

  // The tasks: one kept at what it uses, one at the limit since it ran out,
  // one not known yet, one that names its memory. A name is text.
  const rows = page.locator('.capacity-tasks tbody tr');
  assert.equal(await rows.count(), 4);
  assert.match(await rows.nth(0).innerText(), /Robot <b>NF<\/b> 1[^]*42[^]*700 MiB[^]*896 MiB/);
  assert.match(await rows.nth(1).innerText(), say(/1\.5 GiB \(the limit\) ran out of memory \(2×\)/, /1\.5 GiB \(o limite\) faltou memória \(2×\)/));
  assert.match(await rows.nth(2).innerText(), say(/needs 3 readings/, /faltam medições \(3\)/));
  assert.match(await rows.nth(3).innerText(), say(/512 MiB \(asked by the task\)/, /512 MiB \(pedido pela tarefa\)/));
  assert.match(await view.innerText(), say(/at most 2 of 4 slots in use · 37 refused for memory · 2 ended/, /até 2 de 4 vagas em uso · 37 recusadas por memória · 2 encerradas/));

  // By hand: what fits changes before anything is saved.
  assert.equal(await page.locator('#capacity-job').inputValue(), say('1.5', '1,5'));
  assert.match(await fit.innerText(), say(/3 to 4/, /de 3 a 4/));
  await page.locator('#capacity-job').fill('2,5');
  assert.match(await fit.innerText(), say(/2 to 4/, /de 2 a 4/));
  await page.locator('#capacity-slots').fill('1');
  assert.match(await fit.innerText(), /: 1$/);
  // Every way people write a size, and what was understood below it (0.4.13).
  const job = page.locator('#capacity-job'), jobIs = page.locator('#capacity-job-is');
  assert.equal(await job.getAttribute('placeholder'), say('e.g. 1.7g', 'ex.: 1,7g'));
  for (const [text, is] of [['1,7', '1.7 GiB'], ['1.7', '1.7 GiB'], ['1,7g', '1.7 GiB'], ['2g', '2 GiB'], ['2 GB', '2 GiB'], ['512m', '512 MiB']]) {
    await job.fill(text);
    assert.equal(await jobIs.innerText(), `= ${say(is, is.replace('.', ','))}`, text);
  }
  await job.fill('2048');
  assert.match(await jobIs.innerText(), say(/^Write 1\.7/, /^Escreva 1,7/));
  assert.match(await jobIs.getAttribute('class'), /bad/);
  await job.fill('2,5');
  // The service's own share, to know what is left (0.4.13).
  assert.equal(await page.locator('#capacity-own').innerText(), say('This service itself: 18 MiB now, 41 MiB at its most since it started. It is part of what is kept for the machine.',
    'O próprio serviço: 18 MiB agora, 41 MiB no máximo desde que iniciou. Isso sai do que fica guardado para a máquina.'));
  // What cannot be is said here, and never sent.
  const wrong = page.locator('#capacity-error');
  for (const [field, value, text] of [['slots', '0', say(/from 1 to 256/, /de 1 a 256/)], ['job', '6', say(/does not fit/, /Não cabe/)], ['job', 'x', say(/^Write 1/, /^Escreva 1/)], ['free', '0,1', say(/does not fit/, /Não cabe/)]]) {
    const input = page.locator(`#capacity-${field}`), before = await input.inputValue();
    await input.fill(value);
    await input.press('Enter');
    await wrong.getByText(text).waitFor();
    await input.fill(before);
    assert.equal(await wrong.innerText(), '');
  }
  assert.equal(fake.sent.length, 0);
  if (SHOTS) await page.locator('#server-box').screenshot({path:`${SHOTS}/capacity-${lang}-${width}.png`});

  // The suggestion: asked first, sent once, in force.
  await page.locator('#capacity-apply').click();
  assert.match(await page.locator('dialog.ask pre').innerText(), /1\.5 GiB → 2\.0 GiB/);
  await ok.click();
  await page.locator('#capacity-note').waitFor();
  assert.deepEqual([fake.sent.length, fake.sent[0].max_slots, fake.sent[0].max_job_memory_bytes, fake.sent[0].min_free_memory_bytes], [1, 4, 2 * GIB, GIB]);
  assert.equal(await page.locator('#capacity-job').inputValue(), '2');
  assert.match(await view.innerText(), say(/this panel \(the server's config says 1\.5 GiB\)/, /este painel \(no servidor: 1\.5 GiB\)/));
  assert.equal(await page.locator('#capacity-apply').count(), 0);
  await page.locator('#capacity-history > summary').click();
  assert.match(await page.locator('#capacity-history li').innerText(), /1\.5 GiB → 2\.0 GiB/);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'the page scrolls sideways');
  if (SHOTS) await page.locator('#server-box').screenshot({path:`${SHOTS}/capacity-saved-${lang}-${width}.png`});

  // Refused by the server: its reason, and what was typed stays.
  await page.locator('#capacity-job').fill('1');
  for (const [status, code, text] of [[409, 'SLOT_REVISION_CONFLICT', say(/settings changed/, /configuração mudou/)], [400, 'CAPACITY_BELOW_REPEAT', say(/recurring job/, /tarefa recorrente/)], [400, 'CAPACITY_MEMORY_INVALID', say(/does not fit/, /Não cabe/)]]) {
    fake.refuse({status, code});
    await page.locator('#capacity-form [type=submit]').click();
    await ok.click();
    await wrong.getByText(text).waitFor();
    assert.equal(await page.locator('#capacity-job').inputValue(), '1');
  }
  fake.refuse(null);

  // Back to what it was before the last change.
  await page.locator('#capacity-undo').click();
  await ok.click();
  await page.waitForFunction(value => document.querySelector('#capacity-job')?.value === value, say('1.5', '1,5'));
  assert.equal(await page.locator('#capacity-history li').count(), 2);
  assert.deepEqual(errors, []);
  // A reading may be under way.
  await page.unrouteAll({behavior:'ignoreErrors'});
  await context.close();
}

(async () => {
  const browser = await chromium.launch({headless:true, ...(process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {}), args:['--no-sandbox']});
  try {
    await Promise.all(['en', 'pt'].flatMap(lang => [1366, 375].map(width => check(browser, lang, width))));
    console.log('PASS: a server\'s capacity is seen, set, refused and undone from the panel');
  } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exit(1); });
