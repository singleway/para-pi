import {test} from 'node:test';
import assert from 'node:assert/strict';
import {createClient} from './work.mjs';

function setup() {
  const client = createClient({postMessage(){throw new Error('unexpected host action');},close(){}});
  return {client,root:client.scope()};
}

test('required services detach and remount with the provider and stay in their group', () => {
  const {root,client} = setup();
  const provider = root.child(), consumer = root.child(), isolated = root.child({isolated:true});
  const log = [];
  consumer.inject(['data','theme'], scope => {
    const value = scope.get('data');
    log.push(`mount ${value}`);
    scope.on('render',()=>log.push(value));
    return () => log.push(`drop ${value}`);
  });
  const remove = provider.provide('data','a');
  assert.equal(consumer.get('data'),'a');
  assert.equal(isolated.get('data'),undefined);
  assert.equal(client.scope().get('data'),undefined);
  assert.throws(()=>provider.provide('data','duplicate'),/duplicate/);
  assert.deepEqual(log,[]);
  provider.provide('theme','dark');
  root.emit('render');
  remove(); root.emit('render');
  provider.provide('data','b');
  isolated.emit('render');
  root.emit('render');
  provider.dispose();
  root.emit('render');
  client.close();
  assert.deepEqual(log,['mount a','a','drop a','mount b','b','drop b']);
});

test('event modes preserve registration order and block repeated downstream execution', async () => {
  const {root,client} = setup();
  const log = [];
  root.on('gate',()=>{ log.push(1); return false; });
  root.on('gate',()=>{ log.push(2); return 0; });
  root.on('gate',()=>log.push(3));
  assert.equal(root.bail('gate'),0);
  assert.deepEqual(log,[1,2]);
  root.on('setup',async()=>{ await Promise.resolve(); log.push(4); });
  root.on('setup',()=>{log.push(5); return 'done';});
  root.on('setup',()=>assert.fail());
  assert.equal(await root.serial('setup'),'done');
  assert.deepEqual(log,[1,2,4,5]);
  root.on('wrap',async (arg,next)=>{
    const result = await next();
    assert.throws(()=>next(),/repeated/);
    return `${arg}(${result})`;
  });
  const off = root.on('wrap',()=> 'veto');
  assert.equal(await root.waterfall('wrap','x',()=>assert.fail()),'x(veto)');
  off();
  assert.equal(await root.waterfall('wrap','x',()=> 'ok'),'x(ok)');
  client.close();
});

const tick = () => new Promise(resolve=>setImmediate(resolve));
test('resources share one producer, retain a good value on error and close on last release', async () => {
  const {root,client} = setup();
  const path = 'workrpi-resource://note/session/123';
  const source = root.resources.source(path);
  assert.equal(root.resources.source(path),source);
  const frames = [];
  let opens = 0, closed = 0;
  const stop = source.subscribe(row=>frames.push(row));
  const provider = {protocol:'note',async *open(address,{signal}) {
    assert.equal(address,path);
    opens++;
    try {
      yield {ok:true,value:'first'};
      yield {ok:false,failure:'offline'};
      await new Promise(resolve=>signal.addEventListener('abort',resolve,{once:true}));
      yield {ok:true,value:'late'};
    } finally { closed++; }
  }};
  const remove = root.resources.register(provider);
  assert.throws(()=>root.resources.register(provider),/duplicate/);
  await tick();
  assert.deepEqual(frames.map(v=>v.status),['none','loading','live','failed']);
  assert.deepEqual(source.getSnapshot(),{status:'failed',value:'first',failure:'offline'});
  const holder = new AbortController();
  root.child().resources.pin(path,holder.signal);
  stop();
  assert.equal(opens,1);
  assert.equal(closed,0);
  holder.abort();
  await tick();
  assert.equal(closed,1);
  assert.deepEqual(source.getSnapshot(),{status:'loading'});
  root.resources.pin(path,holder.signal);
  assert.equal(opens,1);
  remove();
  assert.equal(source.getSnapshot().status,'none');
  client.close();
});

test('only ParaPi resource addresses can activate a panel provider', async () => {
  const {root,client} = setup();
  const opened = [];
  root.resources.register({protocol:'note',async *open(address) {
    opened.push(address);
    yield {ok:true,value:'ok'};
  }});
  for (const address of ['dsh-resource://note/item','https://note/item','workrpi-resource://note:80/item']) {
    const source = root.resources.source(address);
    const stop = source.subscribe(state=>assert.equal(state.status,'none'));
    assert.equal(source.getSnapshot().status,'none');
    stop();
  }
  const local = root.resources.source('workrpi-resource://note/item');
  local.subscribe(()=>{});
  await tick();
  assert.deepEqual(opened,['workrpi-resource://note/item']);
  assert.equal(local.getSnapshot().status,'live');
  client.close();
});

test('provider replacement fences stale frames and scope teardown closes subscriptions',async()=>{
  const {root,client} = setup();
  const path = 'workrpi-resource://note/item';
  const reader = root.child(), writer = root.child();
  const values = [];
  const source = reader.resources.source(path);
  source.subscribe(row=>values.push(row.status === 'live' ? row.value : row.status));
  assert.equal(reader.resources.source('/outside').getSnapshot().status,'none');
  let release;
  const delayed = new Promise(resolve=>{release=resolve;});
  writer.resources.register({protocol:'note',async *open(){await delayed;yield {ok:true,value:'stale'};}});
  writer.dispose();
  root.resources.register({protocol:'note',async *open(){yield {ok:true,value:'new'};}});
  release();
  await tick();
  assert.deepEqual(values,['none','loading','none','loading','new']);
  reader.dispose();
  assert.throws(()=>source.getSnapshot(),/disposed/);
  assert.equal(root.resources.source(path).getSnapshot().status,'loading');
  client.close();
});

test('local slot owners withdraw injected descendants and recreate them on remount',()=>{
  const {root,client} = setup();
  let mounted = 0, disposed = 0;
  root.slots.inject('outer', scope => {
    mounted++;
    scope.slots.declare('inner','single');
    scope.slots.register('outer',{render:p=>scope.slots.render('inner',p)});
    return () => disposed++;
  });
  root.slots.inject('inner',scope=>{
    scope.slots.register('inner',{priority:9,render:()=> 'shadow'});
    scope.slots.register('inner',{priority:1,render:p=>p});
  });
  assert.throws(()=>root.slots.register('outer',{render:()=>0}),/Undeclared/);
  const remove = root.slots.declare('outer','single');
  assert.throws(()=>root.slots.declare('outer','single'),/duplicate/);
  assert.equal(root.slots.render('outer','ok'),'ok');
  remove();
  assert.throws(()=>root.slots.render('inner',{}),/Undeclared/);
  root.slots.declare('outer','single');
  assert.equal(root.slots.render('outer','again'),'again');
  client.close();
  assert.deepEqual([mounted,disposed],[2,2]);
});

test('lists, keys, selectors and wrapper layers follow the client slot ordering contract',()=>{
  const {root,client} = setup();
  const slots = root.slots;
  for (const kind of ['list','keyed','chain','hoc']) slots.declare(kind,kind);
  slots.register('list',{id:'b',order:2,render:()=>2});
  slots.register('list',{id:'b',priority:5,render:()=>3});
  slots.register('list',{id:'a',render:()=>1});
  assert.deepEqual(slots.render('list',{}),[1,2]);
  assert.deepEqual(slots.render('list',{},{only:'a'}),[1]);
  slots.register('keyed',{key:'rust',render:()=>1});
  assert.equal(slots.render('keyed',{},{entryKey:'rust'}),1);
  assert.equal(slots.render('keyed',{},{entryKey:'js',fallback:0}),0);
  slots.register('chain',{select:p=>p.match ? 0 : null,render:(_,{matched})=>matched});
  slots.register('chain',{priority:4,select:()=>null,render:()=>assert.fail()});
  assert.equal(slots.render('chain',{match:true}),0);
  assert.equal(slots.render('chain',{}, {fallback:'empty'}),'empty');
  slots.register('hoc',{id:'layer',order:1,render:(_,{children})=>`a${children()}`});
  slots.register('hoc',{id:'layer',key:'x',priority:99,order:1,render:(_,{children})=>`x${children()}`});
  slots.register('hoc',{id:'outer',render:(_,{children})=>`[${children()}]`});
  assert.equal(slots.render('hoc',{}, {fallback:'o'}),'[ao]');
  assert.equal(slots.render('hoc',{}, {entryKey:'x',fallback:'o'}),'[xo]');
  slots.register('hoc',{id:'stop',order:-1,render:()=> 'intercept'});
  assert.equal(slots.render('hoc',{}),'intercept');
  client.close();
});

test('packaged reader discovers capabilities, binds, reads once and recovers a lost result event',async()=>{
  const {readFile} = await import('node:fs/promises');
  const {runInNewContext} = await import('node:vm');
  const {webcrypto} = await import('node:crypto');
  const example = new URL('../../../../examples/work-plugin-session-reader/',import.meta.url);
  const actions = JSON.parse(await readFile(new URL('panels/component.json',example),'utf8')).actions;
  const code = await readFile(new URL('reader.mjs',example),'utf8');
  const {newRequestId} = await import('./work.mjs');
  const elements = new Map();
  function element(key) {
    if (!elements.has(key)) elements.set(key,{});
    return elements.get(key);
  }
  let start, write;
  const calls = [];
  const port = {close(){},postMessage(message){
    const {action,id,arguments:args} = message;
    assert.ok(Object.hasOwn(actions,action));
    calls.push(action);
    const replies = {inspect:{actions},bind:{handle:'h'},turns:{subscription:'s',cursor:1},
      catalog:{supported:true,generation:'g',tools:[{name:'read',schemaId:'schema'}]},
      read:{callId:'read-id'},receipt:{state:'completed',callId:'read-id',result:{text:'example result'}},
      release:{released:true},off:{removed:true}};
    if (action==='read') write=args;
    if (action==='receipt') assert.equal(args.requestId,write.requestId);
    queueMicrotask(()=>port.onmessage({data:{type:'result',id,value:replies[action]}}));
  }};
  const client = createClient(port);
  runInNewContext(code,{document:{getElementById:element},crypto:webcrypto,newRequestId,
    window:{addEventListener(name,callback){if(name==='work-ready')start=callback;}}});
  await start({detail:client});
  await element('open').onclick();
  await element('read').onclick();
  assert.match(write.requestId,/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  assert.equal(write.arguments.path,'README.md');
  assert.equal(element('content').textContent,'example result');
  await element('query').onclick();
  await element('release').onclick();
  assert.equal(element('content').textContent,'');
  assert.deepEqual(calls,['inspect','bind','turns','catalog','read','receipt','receipt','release','off']);
  client.close();
});

test('version activation withdraws old effects, fences stale disposal and tracks service readiness',()=>{
  const {root,client} = setup();
  const log = [];
  const version = n => ({name:'view',version:n,requires:['theme'],setup(ctx,config){
    log.push([n,ctx.get('theme'),config]);
    ctx.on('draw',()=>log.push(n));
    return () => log.push(`drop ${n}`);
  }});
  const v1 = root.modules.define(version('1'));
  const v2 = root.modules.define(version('2'));
  assert.throws(()=>root.modules.define(version('2')),/Duplicate/);
  assert.throws(()=>root.modules.activate('view','3'),/Unknown/);
  const first = root.modules.activate('view','1','secret');
  assert.deepEqual(root.modules.list(),[{name:'view',versions:['1','2'],active:'1',running:false}]);
  const remove = root.provide('theme','dark');
  assert.equal(root.modules.list()[0].running,true);
  root.modules.activate('view','2','light');
  v1(); first(); root.emit('draw');
  remove();
  assert.equal(root.modules.list()[0].running,false);
  root.provide('theme','new');
  v2();
  assert.deepEqual(root.modules.list(),[]);
  assert.deepEqual(log,[['1','dark','secret'],'drop 1',['2','dark','light'],'2','drop 2',['2','new','light'],'drop 2']);
  client.close();
});

test('replacing a service from a disposer remounts every dependent with the new binding', () => {
  const {root,client} = setup();
  const remove = root.provide('data','first');
  root.inject(['data'], ctx => {
    if (ctx.get('data') === 'first') return () => root.provide('data','replacement');
  });
  const log = [];
  root.inject(['data','data'], ctx => {
    const value = ctx.get('data');
    log.push(value);
    return () => log.push('drop '+value);
  });
  remove();
  assert.deepEqual(log,['first','drop first','replacement']);
  client.close();
  assert.equal(log.at(-1),'drop replacement');
});

test('resource notifications skip disposed subscribers and snapshots are always read-only', async () => {
  const {root,client} = setup();
  const source = root.resources.source('workrpi-resource://note/item');
  assert.ok(Object.isFrozen(source.getSnapshot()));
  const log = [];
  const first = source.subscribe(row => { if (row.status === 'live') second(); });
  const second = source.subscribe(row => log.push(row.status));
  const remove = root.resources.register({protocol:'note', async *open(){
    yield {ok:true,value:'live'};
  }});
  await tick();
  assert.deepEqual(log,['none','loading']);
  first();
  assert.equal(source.getSnapshot().status,'loading');
  remove();
  assert.equal(source.getSnapshot().status,'none');
  client.close();
});

test('slots skip contributions removed during list, selector and wrapper rendering', () => {
  const {root,client} = setup();
  const {slots} = root;
  slots.declare('list','list');
  slots.register('list',{id:'first',render(){ removeNext(); return 'first'; }});
  const removeNext = slots.register('list',{id:'second',render:()=>assert.fail('removed entry')});
  assert.deepEqual(slots.render('list',{}),['first']);
  slots.declare('chain','chain');
  const withdraw = slots.register('chain',{select(){ withdraw(); return true; },render:()=>assert.fail('stale match')});
  assert.equal(slots.render('chain',{},{fallback:0}),0);
  slots.declare('wrapper','hoc');
  slots.register('wrapper',{id:'outer',render(_, {children}) { dropInner(); return children(); }});
  const dropInner = slots.register('wrapper',{id:'inner',render:()=>assert.fail('removed wrapper')});
  assert.equal(slots.render('wrapper',{},{fallback:'content'}),'content');
  client.close();
});
