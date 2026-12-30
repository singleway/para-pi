// Explicit opt-in development helpers. No host access except the supplied client.
import {createClient} from './work.mjs';

export function debugPanel(panel, {capacity=128, clock=()=>performance.now()}={}) {
  if (!Number.isInteger(capacity) || capacity < 1 || capacity > 1024) throw new RangeError('Invalid history size');
  const history = [], pending = new Map(), stops = new Set();
  let sequence = 0, closed = false;
  const record = row => {
    history.push(Object.freeze(row));
    if (history.length > capacity) history.shift();
  };
  const off = panel.onEvent(event => {
    record({id:++sequence, type:'event', name:event.type === 'theme' ? 'theme' : event.field});
  });
  async function call(action, args={}, timeout) {
    if (closed) throw new Error('Debugger detached');
    const id = ++sequence;
    if (stops.has(action)) {
      await new Promise((resolve, reject) => pending.set(id, {action, resolve, reject}));
      if (closed) throw new Error('Debugger detached');
    }
    const start = clock();
    try {
      const value = await panel.call(action, args, timeout);
      record({id, type:'call', name:action, ok:true, elapsedMs:clock()-start});
      return value;
    } catch (error) {
      record({id, type:'call', name:action, ok:false, elapsedMs:clock()-start});
      throw error;
    }
  }
  return Object.freeze({
    call,
    breakpoint(action, enabled=true) {
      if (!action || typeof action !== 'string') throw new Error('Invalid action');
      if (enabled) stops.add(action); else stops.delete(action);
    },
    paused: () => Array.from(pending, ([id,{action}])=>({id,action})),
    resume(id, allow=true) {
      const job = pending.get(id);
      if (!pending.delete(id)) return false;
      if (allow) job.resolve(); else job.reject(new Error('Cancelled by debugger'));
      return true;
    },
    history: () => history.slice(),
    profile() {
      const stats = new Map();
      for (const row of history) {
        if (row.type !== 'call') continue;
        const item = stats.get(row.name) ?? {action:row.name,count:0,errors:0,totalMs:0,peakMs:0};
        item.count++;
        item.errors += Number(!row.ok);
        item.totalMs += row.elapsedMs;
        item.peakMs = Math.max(item.peakMs,row.elapsedMs);
        stats.set(row.name,item);
      }
      return [...stats.values()];
    },
    detach() {
      if (closed) return;
      closed = true;
      off();
      for (const job of pending.values()) job.reject(new Error('Debugger detached'));
      pending.clear();
      stops.clear();
    }
  });
}

// The mock runs the real MessagePort client and scope implementation. Route functions
// are explicit fixtures. Revocation and navigation abort live calls and drop late results.
export function mockHost(actions, handlers, {local=true, grants=[]}={}) {
  const declared = new Map(Object.entries(structuredClone(actions)));
  const routes = new Map(Object.entries(handlers));
  const authorized = new Set(grants), live = new Map();
  let closed = false;
  let navigation = 0;
  const reply = data => { if (!closed) port.onmessage({data:structuredClone(data)}); };
  function abort(predicate, message) {
    for (const [id,job] of live) {
      if (!predicate(job)) continue;
      live.delete(id);
      job.controller.abort();
      reply({type:'result',id,error:message});
    }
  }
  async function handle({id,action,arguments:args}, origin) {
    if (closed) return;
    if (origin !== navigation) {
      reply({type:'result',id,error:'Navigation changed'});
      return;
    }
    const spec = declared.get(action);
    if (!spec || !authorized.has(spec.capability) || spec.localOnly && !local) {
      reply({type:'result',id,error:'Action denied'});
      return;
    }
    const route = routes.get(spec.capability);
    if (!route) { reply({type:'result',id,error:'Missing fixture'}); return; }
    const controller = new AbortController();
    live.set(id, {controller,capability:spec.capability});
    try {
      const value = await route(args,{action,signal:controller.signal});
      if (live.has(id)) reply({type:'result',id,value});
    } catch {
      if (live.has(id)) reply({type:'result',id,error:'Fixture failed'});
    } finally { live.delete(id); }
  }
  const port = {
    onmessage:null,
    postMessage(message) {
      const data = structuredClone(message);
      const origin = navigation;
      queueMicrotask(()=>handle(data, origin));
    },
    close() { closed = true; abort(()=>true,'Closed'); }
  };
  const panel = createClient(port);
  return Object.freeze({
    panel,
    emit: reply,
    revoke(capability) {
      authorized.delete(capability);
      abort(job=>job.capability===capability,'Grant revoked');
    },
    navigate() {
      navigation++;
      abort(()=>true,'Navigation changed');
    },
    close: () => panel.close()
  });
}
