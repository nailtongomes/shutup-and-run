import {readFile} from 'node:fs/promises';
import {test} from 'node:test';
import assert from 'node:assert/strict';
const source=await readFile(new URL('../../src/monitor/ui/repeat-env.js',import.meta.url),'utf8');
const {environmentDelta,editOutcome}=await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
test('untouched blanks are kept; explicit empty set and remove are distinct',()=>{
 const d=environmentDelta([{name:'SECRET',mode:'keep',text:''},{name:'EMPTY',mode:'set',text:''},{name:'OLD',mode:'remove',text:'never sent'}]);
 assert.deepEqual({...d.set},{EMPTY:''});assert.deepEqual(d.remove,['OLD']);
 assert(!JSON.stringify(d).includes('never sent'));assert(!JSON.stringify(d).includes('SECRET'));
});
test('values preserve whitespace, Unicode, equals and JSON CRLF without implicit parsing',()=>{
 const value=' \r\n"ação🔑\\$= ';
 const d=environmentDelta([{name:'API_KEY',mode:'set',text:JSON.stringify(value),json:true},{name:'RAW',mode:'set',text:'"literal"'}]);
 assert.equal(d.set.API_KEY,value);assert.equal(d.set.RAW,'"literal"');
});
test('invalid actions, duplicate keys and non-string JSON are rejected',()=>{
 for(const rows of [[],[{name:'BAD-NAME',mode:'set',text:'s'}],[{name:'A',mode:'keep'},{name:'A',mode:'set',text:'x'}],[{name:'A',mode:'set',text:'123',json:true}],[{name:'A',mode:'set',text:'not-json',json:true}],[{name:'A',mode:'implicit',text:''}]]) assert.throws(()=>environmentDelta(rows));
});
test('prototype-like names are ordinary own keys',()=>{
 const d=environmentDelta([{name:'__proto__',mode:'set',text:'value'}]);
 assert.equal(d.set.__proto__,'value');assert.equal(JSON.parse(JSON.stringify(d)).set.__proto__,'value');
});
test('a lost response is confirmed only for its own edit id and next revision',()=>{
 const pending={revision:3,edit_id:'mine'};
 assert.equal(editOutcome({revision:4,edit_id:'mine'},pending),'confirmed');
 assert.equal(editOutcome({revision:4,edit_id:'other'},pending),'conflict');
 assert.equal(editOutcome({revision:5,edit_id:'mine'},pending),'conflict');
 assert.equal(editOutcome({revision:3,edit_id:null},pending),'unknown');
});
