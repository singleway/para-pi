// ParaPi panel protocol 1. The host grants actions from component.json.
// Opaque sandbox origins can omit randomUUID even when getRandomValues is available.
export function newRequestId() {
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  return Array.from(bytes,(byte,i) => ([4,6,8,10].includes(i) ? '-' : '') + byte.toString(16).padStart(2,'0')).join('');
}

export function createClient(port) {
  const pending = new Map();
  const listeners = new Set();
  const scopes = new Set();
  let sequence = 0;
  let closed = false;
  port.onmessage = ({data}) => {
    if (data?.type === 'hostState' || data?.type === 'theme') {
      for (const listener of listeners) listener(data);
      return;
    }
    if (data?.type !== 'result') return;
    const call = pending.get(data.id);
    if (!call) return;
    pending.delete(data.id);
    clearTimeout(call.timer);
    if (typeof data.error === 'string') call.reject(new Error(data.error));
    else call.resolve(data.value);
  };
  const client = Object.freeze({
    scope() {
      if (closed) throw new Error('Panel closed');
      return panelScope(client, dispose => {
        scopes.add(dispose);
        return () => scopes.delete(dispose);
      });
    },
    call(action, args = {}, timeout = 240000) {
      return new Promise((resolve, reject) => {
        if (closed) throw new Error('Panel closed');
        if (pending.size >= 8) throw new Error('Too many pending requests');
        const id = String(++sequence);
        const timer = setTimeout(() => {
          pending.delete(id);
          reject(new Error('Request timed out. Check the result before retrying.'));
        }, timeout);
        pending.set(id, {resolve, reject, timer});
        try { port.postMessage({type:'call', id, action, arguments:args}); }
        catch (error) { clearTimeout(timer); pending.delete(id); reject(error); }
      });
    },
    onEvent(listener) {
      if (closed) throw new Error('Panel closed');
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    close() {
      if (closed) return;
      closed = true;
      for (const dispose of [...scopes]) {
        try { dispose(); } catch (error) { console.error(error); }
      }
      for (const item of pending.values()) {
        clearTimeout(item.timer);
        item.reject(new Error('Panel closed'));
      }
      pending.clear();
      listeners.clear();
      port.close();
    }
  });
  return client;
}

// A scope owns only in-panel effects. All host operations still use the granted port.
function panelScope(client, attach, group = createGroup()) {
  const controller = new AbortController();
  const effects = new Set();
  const {signal} = controller;
  function check() {
    if (signal.aborted) throw new Error('Scope disposed');
  }
  function own(cleanup) {
    const stop = () => {
      if (effects.delete(stop)) cleanup();
    };
    effects.add(stop);
    if (signal.aborted) stop();
    return stop;
  }
  function dispose() {
    if (signal.aborted) return;
    controller.abort();
    const errors = [];
    for (const stop of [...effects].reverse()) {
      try { stop(); } catch (error) { errors.push(error); }
    }
    if (errors.length) throw new AggregateError(errors, 'Panel cleanup failed');
  }
  own(attach(dispose));
  function onEvent(listener) {
    check();
    return own(client.onEvent(listener));
  }
  async function subscribe(action, unsubscribe, args, listener) {
    check();
    const early = [];
    let id, overflow = false, ended = false;
    const handle = args.handle;
    function emit(value) {
      if (ended || signal.aborted || value.subscription !== id) return;
      if (value.event.kind === 'reset') {
        ended = true;
        stop();
      }
      listener(value.event);
    }
    const off = onEvent(message => {
      if (message.type !== 'hostState' || message.field !== 'sessionEvent' ||
          message.value?.handle !== handle) return;
      if (id) emit(message.value);
      else if (early.length < 64) early.push(message.value);
      else overflow = true;
    });
    const stop = own(() => {
      off();
      if (id) client.call(unsubscribe, {subscription:id}).catch(() => {});
    });
    try {
      const reply = await client.call(action, args);
      if (!reply?.subscription) throw new Error('Invalid subscription response');
      id = reply.subscription;
      if (signal.aborted) {
        await client.call(unsubscribe, {subscription:id});
        check();
      }
      if (overflow) emit({subscription:id,event:{kind:'reset'}});
      else for (const value of early) emit(value);
      early.length = 0;
      if (ended) stop();
      return Object.freeze({...reply, dispose:stop});
    } catch (error) {
      stop();
      throw error;
    }
  }
  function child({isolated = false} = {}) {
    check();
    return panelScope(client, disposeChild => own(disposeChild), isolated ? createGroup() : group);
  }
  return Object.freeze({
    signal, dispose, onEvent, subscribe, child,
    modules:moduleRegistry(check,own,child),
    ...localContext(group,check,own,child),
    effect(setup) {
      check();
      const cleanup = setup(signal);
      if (typeof cleanup !== 'function') throw new TypeError('An effect must return a disposer');
      return own(cleanup);
    },
    async call(action, args, timeout) {
      check();
      const result = await client.call(action, args, timeout);
      check();
      return result;
    }
  });
}

// Only factories already bundled into this archive can be activated here.
// Configuration is passed to the module, never included in the public directory.
function moduleRegistry(check, own, child) {
  const modules = new Map();
  function stop(entry) {
    const old = entry.active;
    entry.active = undefined;
    old?.scope.dispose();
  }
  function change(entry, operation) {
    if (entry.changing) throw new Error('Module change already in progress');
    entry.changing = true;
    try { return operation(); } finally { entry.changing = false; }
  }
  return Object.freeze({
    define({name, version, requires = [], setup}) {
      check();
      if (typeof name !== 'string' || !name || typeof version !== 'string' || !version ||
          typeof setup !== 'function' || !Array.isArray(requires) || requires.some(s=>typeof s !== 'string' || !s)) {
        throw new TypeError('Invalid module');
      }
      const entry = modules.get(name) ?? {versions:new Map()};
      if (entry.versions.has(version)) throw new Error('Duplicate module version');
      modules.set(name,entry);
      entry.versions.set(version,{setup,requires:[...requires]});
      return own(() => {
        entry.versions.delete(version);
        if (!entry.versions.size) modules.delete(name);
        if (entry.active?.version === version) stop(entry);
      });
    },
    activate(name, version, config) {
      check();
      const entry = modules.get(name);
      const definition = entry?.versions.get(version);
      if (!definition) throw new Error('Unknown module version');
      return change(entry,() => {
        stop(entry);
        check();
        if (!entry.versions.has(version)) throw new Error('Module removed');
        const scope = child();
        const active = {scope,version,running:false};
        entry.active = active;
        try {
          scope.inject(definition.requires, ctx => {
            ctx.effect(() => () => { active.running = false; });
            const cleanup = definition.setup(ctx,config);
            active.running = !ctx.signal.aborted;
            return cleanup;
          });
        } catch (error) {
          stop(entry);
          throw error;
        }
        // A disposer obtained before a reload cannot stop the new instance.
        return () => { if (entry.active === active) change(entry,()=>stop(entry)); };
      });
    },
    list() {
      check();
      return [...modules].map(([name,entry])=>({name,versions:[...entry.versions.keys()],
        active:entry.active?.version ?? null, running:entry.active?.running ?? false}));
    }
  });
}

// Local modules share only the current scope tree, never host grants or ports.
function createGroup() {
  const services = new Map();
  const dependencies = new Set();
  const events = new Map();
  const resources = resourceRegistry();
  function refresh() {
    const errors = [];
    for (const update of [...dependencies]) {
      try { update(); } catch (error) { errors.push(error); }
    }
    if (errors.length) throw new AggregateError(errors, 'Service update failed');
  }
  return {services, dependencies, events, resources, refresh, slots:new Map()};
}

function localContext(group, check, own, child) {
  const {services, dependencies, events, refresh} = group;
  function listeners(name) {
    check();
    return [...(events.get(name) ?? [])];
  }
  function handled(value) { return value != null && value !== false; }
  function inject(names, setup) {
    check();
    const required = [...names];
    let active, removed = false;
    function update() {
      if (removed) return;
      if (!required.every(name => services.has(name))) {
        const old = active;
        active = undefined;
        old?.dispose();
      } else if (!active) {
        const scope = child();
        active = scope;
        try {
          const dispose = setup(scope);
          if (dispose != null) {
            if (typeof dispose !== 'function') throw new TypeError('Expected synchronous module setup');
            if (scope.signal.aborted) dispose();
            else scope.effect(() => dispose);
          }
        } catch (error) {
          active = undefined;
          scope.dispose();
          throw error;
        }
      }
    }
    dependencies.add(update);
    const stop = own(() => {
      removed = true;
      dependencies.delete(update);
      active?.dispose();
    });
    try { update(); } catch (error) { stop(); throw error; }
    return stop;
  }
  function provide(name, value) {
    check();
    if (value === undefined || services.has(name)) throw new Error('Invalid or duplicate service');
    services.set(name, value);
    const remove = own(() => { services.delete(name); refresh(); });
    try { refresh(); } catch (error) { remove(); throw error; }
    return remove;
  }
  return {
    slots: localSlots(group,check,own,provide,inject),
    provide(name,value) {
      if (typeof name !== 'string' || !name) throw new TypeError('Invalid service name');
      return provide(name,value);
    },
    get(name) { check(); return services.get(name); },
    inject,
    on(name, handler) {
      check();
      const set = events.get(name) ?? new Set();
      const item = {handler, live:true};
      set.add(item);
      events.set(name,set);
      return own(() => {
        item.live = false;
        set.delete(item);
        if (!set.size) events.delete(name);
      });
    },
    emit(name, ...args) {
      for (const item of listeners(name)) if (item.live) item.handler(...args);
    },
    bail(name, ...args) {
      for (const item of listeners(name)) {
        if (!item.live) continue;
        const result = item.handler(...args);
        if (handled(result)) return result;
      }
    },
    async serial(name, ...args) {
      for (const item of listeners(name)) {
        check();
        if (!item.live) continue;
        const result = await item.handler(...args);
        check();
        if (item.live && handled(result)) return result;
      }
    },
    async waterfall(name, input, last) {
      const items = listeners(name);
      async function invoke(index) {
        check();
        while (items[index] && !items[index].live) index++;
        if (index === items.length) return last(input);
        const item = items[index];
        let called = false, finished = false;
        try {
          const value = await item.handler(input, () => {
            if (!item.live || called || finished) throw new Error('Inactive or repeated next()');
            called = true;
            return invoke(index + 1);
          });
          check();
          if (!item.live) throw new Error('Listener disposed');
          return value;
        } finally { finished = true; }
      }
      const result = await invoke(0);
      check();
      return result;
    },
    resources: group.resources.bind(check,own)
  };
}

// Renderer-neutral composition inside a single trusted panel document. Native
// cross-archive placements are always resolved by the desktop slot registry.
function localSlots(group, check, own, provide, inject) {
  const slots = group.slots;
  const key = name => {
    if (typeof name !== 'string' || !name) throw new TypeError('Invalid slot name');
    if (!slots.has(name)) slots.set(name,Symbol(name));
    return slots.get(name);
  };
  const lookup = name => {
    check();
    const slot = group.services.get(key(name));
    if (!slot) throw new Error(`Undeclared slot ${name}`);
    return slot;
  };
  return Object.freeze({
    declare(name, mode) {
      check();
      if (!['single','list','keyed','chain','hoc'].includes(mode)) throw new TypeError('Invalid slot mode');
      return provide(key(name),{mode,entries:new Set(),sequence:0});
    },
    inject(name, setup) { return inject([key(name)],setup); },
    register(name, definition) {
      const slot = lookup(name);
      const entry = {order:0,priority:0,...definition,sequence:++slot.sequence};
      if (typeof entry.render !== 'function' || !Number.isFinite(entry.order) ||
          !Number.isFinite(entry.priority) ||
          (['list','hoc'].includes(slot.mode) && (!entry.id || typeof entry.id !== 'string')) ||
          (slot.mode === 'keyed' && typeof entry.key !== 'string') ||
          (slot.mode === 'chain' && typeof entry.select !== 'function')) {
        throw new TypeError('Invalid slot entry');
      }
      slot.entries.add(entry);
      return own(() => slot.entries.delete(entry));
    },
    render(name, props, {entryKey,only,fallback} = {}) {
      const {mode,entries} = lookup(name);
      const ranked = [...entries].sort((a,b)=>a.priority-b.priority || a.sequence-b.sequence);
      if (mode === 'chain') {
        for (const entry of ranked) {
          const matched = entry.select(props);
          if (matched != null) return entry.render(props,{matched});
        }
        return fallback;
      }
      if (mode === 'keyed' || mode === 'single') {
        const entry = ranked.find(item=>mode==='single' || item.key === entryKey);
        return entry ? entry.render(props,{}) : fallback;
      }
      const cells = new Map();
      for (const entry of ranked) {
        if (mode === 'hoc' && entry.key !== undefined && entry.key !== entryKey) continue;
        if (mode === 'list' && only !== undefined && only !== entry.id) continue;
        const current = cells.get(entry.id);
        if (!current || (mode==='hoc' && current.key === undefined && entry.key !== undefined)) {
          cells.set(entry.id,entry);
        }
      }
      if (!cells.size) return fallback;
      const items = [...cells.values()].sort((a,b)=>a.order-b.order ||
        (mode === 'hoc' ? a.priority-b.priority : 0) || a.sequence-b.sequence);
      if (mode === 'list') return items.map(entry=>entry.render(props,{}));
      const layer = index => {
        check();
        if (index === items.length) return fallback;
        const entry = items[index];
        let used = false;
        return entry.render(props,{children() {
          if (used || !entries.has(entry) || group.services.get(key(name))?.entries !== entries) {
            throw new Error('Inactive or repeated slot children');
          }
          used = true;
          return layer(index+1);
        }});
      };
      return layer(0);
    }
  });
}

// Addresses are opaque keys. No URL is fetched and no filesystem path is opened.
function resourceRegistry() {
  const providers = new Map(), records = new Map();
  function record(address) {
    if (records.has(address)) return records.get(address);
    let protocol;
    try {
      const url = new URL(address);
      if (url.protocol === 'workrpi-resource:' && !url.username && !url.password && !url.port) {
        protocol = url.hostname.toLowerCase();
      }
    } catch { /* A non-resource address has no provider. */ }
    const row = {address, protocol, holds:new Set(), snapshot:{status:providers.has(protocol) ? 'loading' : 'none'}};
    records.set(address,row);
    return row;
  }
  function publish(row, snapshot) {
    row.snapshot = Object.freeze(snapshot);
    for (const notify of [...row.holds]) {
      try { notify(row.snapshot); } catch (error) { console.error(error); }
    }
  }
  async function read(row, provider, signal) {
    try {
      for await (const frame of provider.open(row.address,{signal})) {
        if (signal.aborted) return;
        if (frame.ok === true) publish(row,{status:'live',value:frame.value});
        else if (frame.ok === false) publish(row,{status:'failed',value:row.snapshot.value,failure:frame.failure});
        else throw new TypeError('Invalid resource frame');
        if (signal.aborted) return;
      }
    } catch (failure) {
      if (!signal.aborted) publish(row,{status:'failed',value:row.snapshot.value,failure});
    }
  }
  function reset(row) {
    const previous = row.controller;
    row.controller = undefined;
    previous?.abort();
    const provider = providers.get(row.protocol);
    const controller = provider && row.holds.size ? new AbortController() : undefined;
    row.controller = controller;
    publish(row,{status:provider ? 'loading' : 'none'});
    if (controller && !controller.signal.aborted) void read(row,provider,controller.signal);
  }
  function changed(protocol) {
    for (const row of records.values()) if (row.protocol === protocol) reset(row);
  }
  return {bind(check,own) {
    const sources = new Map();
    function source(address) {
      check();
      if (sources.has(address)) return sources.get(address);
      const row = record(address);
      const view = Object.freeze({
        getSnapshot() { check(); return row.snapshot; },
        subscribe(listener) {
          check();
          const notify = value => listener(value);
          row.holds.add(notify);
          const stop = own(() => {
            row.holds.delete(notify);
            if (!row.holds.size) reset(row);
          });
          if (row.holds.size === 1) reset(row);
          else {
            try { listener(row.snapshot); } catch (error) { stop(); throw error; }
          }
          return stop;
        }
      });
      sources.set(address,view);
      return view;
    }
    return Object.freeze({
      register(provider) {
        check();
        const {protocol} = provider;
        if (typeof protocol !== 'string' || !/^[a-z][a-z0-9-]*$/.test(protocol) || typeof provider.open !== 'function' || providers.has(protocol)) {
          throw new Error('Invalid or duplicate resource provider');
        }
        providers.set(protocol,provider);
        const remove = own(() => { providers.delete(protocol); changed(protocol); });
        changed(protocol);
        return remove;
      },
      source,
      pin(address, signal) {
        check();
        if (signal.aborted) return;
        const release = source(address).subscribe(() => {});
        const stop = own(() => { signal.removeEventListener('abort',stop); release(); });
        if (signal.aborted) stop();
        else signal.addEventListener('abort',stop,{once:true});
      }
    });
  }};
}

if (typeof window !== 'undefined' && window !== parent) {
  function connect(event) {
    if (event.source !== parent || event.data?.type !== 'rpi-component-init' ||
        event.data.protocol !== 1 || event.ports.length !== 1) return;
    window.removeEventListener('message', connect);
    const work = createClient(event.ports[0]);
    window.addEventListener('pagehide', () => work.close(), {once:true});
    window.dispatchEvent(new CustomEvent('work-ready', {detail:work}));
  }
  window.addEventListener('message', connect);
  parent.postMessage({type:'rpi-component-ready', protocol:1}, '*');
}

// Read on demand and release the host stream when a consumer stops early.
export async function* streamText(panel, actions, input, signal) {
  signal?.throwIfAborted();
  const {stream} = await panel.call(actions.stream, input);
  let offset = 0;
  let complete = false;
  try {
    for (;;) {
      signal?.throwIfAborted();
      const frame = await panel.call(actions.read, {stream, offset});
      complete = frame.done;
      if (frame.error) throw new Error(frame.error);
      if (!Number.isSafeInteger(frame.offset) || frame.offset < offset ||
          (frame.delta && frame.offset === offset)) throw new Error('Invalid model cursor');
      offset = frame.offset;
      if (frame.delta || complete) yield frame;
      if (complete) break;
      if (!frame.delta) await new Promise(resolve => setTimeout(resolve, 100));
    }
  } finally {
    if (!complete) await panel.call(actions.cancel, {stream}).catch(() => {});
  }
}
