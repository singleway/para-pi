import test from 'node:test';
import assert from 'node:assert/strict';
import {mockHost,debugPanel} from './devtools.mjs';
const actions = {save:{capability:'desktop.state.set',localOnly:true}};
const grants = ['desktop.state.set'];

test('breakpoints pause before dispatch, permit only one resume and never log data', async () => {
  let calls=0,time=0;
  const host=mockHost(actions,{'desktop.state.set':()=>{calls++;time+=7;return 'private';}},{grants});
  const debug=debugPanel(host.panel,{clock:()=>time,capacity:3});
  debug.breakpoint('save');
  const op=debug.call('save',{value:'private'});
  assert.equal(calls,0);
  assert.deepEqual(debug.paused(),[{id:1,action:'save'}]);
  assert.equal(debug.resume(1),true);
  assert.equal(debug.resume(1),false);
  assert.equal(await op,'private');
  host.emit({type:'hostState',field:'chat',value:'private'});
  await assert.rejects(debug.call('unknown'),/denied/);
  assert.equal(calls,1);
  assert.equal(JSON.stringify(debug.history()).includes('private'),false);
  assert.deepEqual(debug.profile()[0],{action:'save',count:1,errors:0,totalMs:7,peakMs:7});
  const cancel = debug.call('save');
  debug.resume(debug.paused()[0].id,false);
  await assert.rejects(cancel,/Cancelled/);
  const pending = debug.call('save');
  debug.detach();
  await assert.rejects(pending,/detached/);
  assert.equal(calls,1);
  assert.equal(await host.panel.call('save'), 'private');
  host.close();
});

test('mock denies missing and remote grants, cancels outstanding callbacks and suppresses stale delivery',async()=>{
  const handlers = {'desktop.state.set':()=>1};
  for (const policy of [{},{local:false,grants}]) {
    const host=mockHost(actions,handlers,policy);
    await assert.rejects(host.panel.call('save'),/denied/);
    host.close();
  }
  for (const reason of ['navigate','revoke']) {
    let finish, signal;
    const host=mockHost(actions,{'desktop.state.set':(_,ctx)=>new Promise(resolve=>{finish=resolve;signal=ctx.signal;})},{grants});
    const result=host.panel.call('save');
    await Promise.resolve();
    host[reason](grants[0]);
    assert.equal(signal.aborted,true);
    finish('late');
    await assert.rejects(result,/revoked|changed/);
    host.close();
  }
});

test('navigation before dispatch rejects queued work without running the old handler', async () => {
  let writes = 0;
  const host = mockHost(actions,{'desktop.state.set':()=>++writes},{grants});
  const stale = host.panel.call('save');
  host.navigate();
  await assert.rejects(stale,/Navigation changed/);
  assert.equal(writes,0);
  assert.equal(await host.panel.call('save'),1);
  host.close();
});
