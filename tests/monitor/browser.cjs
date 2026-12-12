// Against scripts/monitor-scene.py + monitor, or an equivalent local fixture.
// URL=http://127.0.0.1:18795 node tests/monitor/browser.cjs
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined });
  try {
    for (const lang of ['en','pt']) {
      const context = await browser.newContext({viewport:{width:lang === 'pt' ? 390 : 1280,height:900}});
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
      await page.goto(process.env.URL || 'http://127.0.0.1:18795/');
      await page.waitForSelector('.tiles');
      assert.equal(await page.locator('link[rel=icon]').getAttribute('href'),'/favicon.svg');
      const icon=await context.request.get((process.env.URL || 'http://127.0.0.1:18795')+'/favicon.svg');
      assert.equal(icon.status(),200); assert.match(icon.headers()['content-type'],/image\/svg\+xml/);
      assert.match(await icon.text(),/<svg/);
      await page.locator('#automations-card > summary').click();
      await page.locator('#more-card > summary').click();
      await page.waitForFunction(()=>localStorage.getItem('monitor.open.more-card')==='1');
      await page.reload();
      await page.waitForSelector('.tiles');
      assert(await page.locator('#more-card').evaluate(e=>e.open));
      assert(await page.locator('#automations-card').evaluate(e=>e.open));
      await page.locator('[data-edit="rpa-server"]').first().click();
      await page.locator('input[name=display_name]').fill('Operações RPA');
      await page.locator('#save-display-name').click();
      await page.locator('#servers [data-select="rpa-server"]').getByText('Operações RPA').waitFor();
      await page.reload();
      await page.locator('#servers [data-select="rpa-server"]').getByText('Operações RPA').waitFor();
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
      await page.waitForTimeout(5500); // A regular refresh must preserve the active filter.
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
      const stop = page.locator('[data-stop-repeat]').first();
      await stop.click();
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
      await context.close();
      console.log(`PASS: ${lang} UI: favicon, filtering, exact env edits, 502 reconciliation and conflicts; cancellation and diagnostics; no JS errors`);
    }
  } finally { await browser.close(); }
})().catch(error=>{console.error(error);process.exitCode=1;});
