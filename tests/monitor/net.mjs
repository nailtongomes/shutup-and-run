// Regression coverage for the shared browser transport; no DOM or dependencies.
import { readFile } from 'node:fs/promises';
import assert from 'node:assert/strict';
import { test } from 'node:test';
const source = await readFile(new URL('../../src/monitor/ui/net.js', import.meta.url), 'utf8');
const { requestJson } = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);

test('HTML 502 is bounded, correlated and does not retry the mutation', async () => {
  let calls = 0;
  globalThis.fetch = async (_, options) => {
    calls++;
    assert.match(options.headers['x-request-id'], /^[a-z0-9-]+$/i);
    return new Response('<html><body>Cloudflare secret stack</body></html>', {status:502,headers:{'cf-ray':'test-ray'}});
  };
  const r = await requestJson('/api/repeats/stop', {method:'POST'});
  assert.equal(r.ok,false); assert.equal(r.status,502); assert.equal(calls,1);
  assert.equal(r.data.outcome,'unknown');
  assert.equal(r.data.cf_ray,'test-ray');
  assert(!JSON.stringify(r).includes('secret stack'));
  assert(!r.data.error.includes('<html>'));
});
test('structured refusal preserves retry guidance and identity', async () => {
  globalThis.fetch = async () => new Response(JSON.stringify({code:'NO_SLOTS',error:'full'}), {status:429,headers:{'retry-after':'15','x-request-id':'worker-id'}});
  const r=await requestJson('/api/push');
  assert.equal(r.data.code,'NO_SLOTS'); assert.equal(r.data.retry_after,'15'); assert.equal(r.data.request_id,'worker-id');
});
test('HTML embedded in JSON errors is not shown', async () => {
  globalThis.fetch=async()=>new Response(JSON.stringify({error:'<html>upstream page</html>'}),{status:502});
  const r=await requestJson('/api/cancel'); assert(!r.data.error.includes('<html>'));
});
test('null, arrays, and disconnected response bodies are failures', async () => {
  for (const text of ['null','[]','broken']) {
    globalThis.fetch=async()=>new Response(text,{status:200});
    assert.equal((await requestJson('/api/state')).ok,false);
  }
  globalThis.fetch=async()=>({text:async()=>{throw new Error('reset');}});
  assert.equal((await requestJson('/api/state')).data.code,'HTTP_NETWORK_ERROR');
  for (const status of [200,502]) {
    globalThis.fetch=async()=>({status,headers:new Headers({'cf-ray':'interrupted-ray'}),text:async()=>{throw new Error('reset');}});
    const r=await requestJson('/api/cancel',{method:'POST'});
    assert.equal(r.status,status); assert.equal(r.data.cf_ray,'interrupted-ray');
    assert.equal(r.data.outcome,'unknown'); assert.equal(r.data.safe_to_retry,false);
    assert.equal(r.data.retryable,true);
  }
});
test('network and timeout failures have an unknown outcome', async () => {
  globalThis.fetch=async()=>{throw new Error('offline');};
  const r=await requestJson('/api/cancel'); assert.equal(r.status,0); assert.equal(r.data.outcome,'unknown');
  const timer=globalThis.setTimeout;
  globalThis.setTimeout=(fn)=>timer(fn,1);
  try {
    globalThis.fetch=async(_,options)=>new Promise((_,reject)=>options.signal.addEventListener('abort',()=>reject(new Error('timeout'))));
    assert.equal((await requestJson('/api/cancel')).data.code,'HTTP_TIMEOUT');
  } finally { globalThis.setTimeout=timer; }
});
test('JSON application refusal is not a successful action', async()=>{
  globalThis.fetch=async()=>new Response(JSON.stringify({ok:false,error:'refused'}),{status:200});
  assert.equal((await requestJson('/api/cancel')).ok,false);
});
