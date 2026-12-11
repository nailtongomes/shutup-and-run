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
      page.on('pageerror',(e)=>errors.push(e.message));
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
      console.log(`PASS: ${lang} UI: HTML 502 reconciled without repeating DELETE; environment result displayed; no JS errors`);
    }
  } finally { await browser.close(); }
})().catch(error=>{console.error(error);process.exitCode=1;});
