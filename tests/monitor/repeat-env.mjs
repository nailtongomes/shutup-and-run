import {readFile} from 'node:fs/promises';
import {test} from 'node:test';
import assert from 'node:assert/strict';
const source=await readFile(new URL('../../src/monitor/ui/repeat-env.js',import.meta.url),'utf8');
const {environmentDelta,editOutcome,readSize,requestDelta,rowMode,shownValue}=await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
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
test('request fields: shown and unchanged are kept, emptied are removed, secrets only on explicit action',()=>{
 const current={image:'repo/worker:1',timeout_secs:600,cpu:null,memory:'1g',shm:null,concurrency_key:'acme',command_args:2,callback:true};
 const same={image:'repo/worker:1',timeout_secs:'600',cpu:'',memory:'1g',shm:'',concurrency_key:'acme',command_mode:'keep',callback_mode:'keep',command:'["never"]',callback:'https://never.example'};
 assert.deepEqual({...requestDelta(current,same)},{});
 const d=requestDelta(current,{...same,image:' repo/worker:2 ',timeout_secs:'',cpu:'1.5',memory:'2147483648',concurrency_key:'',command_mode:'set',command:'["--day","1"]',callback_mode:'remove'});
 assert.deepEqual({...d},{image:'repo/worker:2',timeout_secs:null,cpu:1.5,memory:2147483648,concurrency_key:null,command:['--day','1'],callback_url:null});
 for(const bad of [{image:''},{timeout_secs:'1.5'},{cpu:'-1'},{command_mode:'set',command:'"one"'},{command_mode:'set',command:'[1]'},{callback_mode:'set',callback:' '},{command_mode:'implicit'}]) assert.throws(()=>requestDelta(current,{...same,...bad}));
});
test('an environment delta may be empty when the request changes',()=>{
 assert.deepEqual(JSON.parse(JSON.stringify(environmentDelta([{name:'A',mode:'keep',text:''}],true))),{set:{},remove:[]});
});
test('a value shown is sent only when it changed',()=>{
 assert.deepEqual(shownValue('a\nb\tção'),{json:false,text:'a\nb\tção'});
 for(const v of ['a\r\nb','\u0001','\r']) assert.deepEqual(shownValue(v),{json:true,text:JSON.stringify(v)});
 const was=shownValue('kept');
 const row=(o={})=>({text:'kept',json:false,was,removed:false,fresh:false,...o});
 assert.equal(rowMode(row()),'keep');
 assert.equal(rowMode(row({text:''})),'set');
 assert.equal(rowMode(row({json:true})),'set');
 assert.equal(rowMode(row({text:'new',removed:true})),'remove');
 assert.equal(rowMode(row({text:'',was:shownValue(''),fresh:true})),'set','a new empty variable is one');
 const d=environmentDelta([{name:'A',...row(),mode:rowMode(row())},{name:'B',text:'',json:false,mode:rowMode(row({text:''}))}]);
 assert.deepEqual(JSON.parse(JSON.stringify(d)),{set:{B:''},remove:[]});
});
test('a size is read as people write it, and sent as every server reads it',()=>{
 const g=1024**3;
 for(const [raw,bytes,text] of [['1,7',Math.round(1.7*g),'1.7g'],['1.7',Math.round(1.7*g),'1.7g'],[' 1,7g ',Math.round(1.7*g),'1.7g'],['2g',2*g,'2g'],['2',2*g,'2g'],['2 GB',2*g,'2g'],['2GiB',2*g,'2g'],['512m',g/2,'512m'],['512 MB',g/2,'512m'],['2147483648',2*g,'2147483648']]) assert.deepEqual(readSize(raw),{bytes,text},raw);
 for(const raw of ['','0','0g','2048','-1','1.700,5','1,2,3','muito','2x','g',null]) assert.equal(readSize(raw),null,String(raw));
});
test('request fields take a comma, and refuse a size nobody can mean',()=>{
 const current={image:'a',timeout_secs:null,cpu:null,memory:'1g',shm:null,concurrency_key:null};
 const form={image:'a',timeout_secs:'',cpu:'',memory:'1g',shm:'',concurrency_key:'',command_mode:'keep',callback_mode:'keep'};
 assert.deepEqual({...requestDelta(current,{...form,cpu:'1,5',memory:'1,7',shm:'512 MB'})},{cpu:1.5,memory:'1.7g',shm:'512m'});
 for(const memory of ['2048','muito','1.000,5']) assert.throws(()=>requestDelta(current,{...form,memory}),/invalid memory/);
});
test('files is sent only when the box changed, and only to a server that knows it',()=>{
 const current={image:'a',timeout_secs:null,cpu:null,memory:null,shm:null,concurrency_key:null,files:false};
 const form={image:'a',timeout_secs:'',cpu:'',memory:'',shm:'',concurrency_key:'',command_mode:'keep',callback_mode:'keep',files:false};
 assert.deepEqual({...requestDelta(current,form)},{});
 assert.deepEqual({...requestDelta(current,{...form,files:true})},{files:true});
 assert.deepEqual({...requestDelta({...current,files:undefined},{...form,files:true})},{});
});
