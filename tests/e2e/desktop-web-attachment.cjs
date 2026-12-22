#!/usr/bin/env node
// Run against actual local builds with an isolated agent, node, and model server.
const assert = require('node:assert/strict');
const { execFileSync, spawn, spawnSync } = require('node:child_process');
const { randomBytes } = require('node:crypto');
const { once } = require('node:events');
const fs = require('node:fs');
const http = require('node:http');
const { createRequire } = require('node:module');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');
const { urlToHttpOptions } = require('node:url');

const [desktop, rpi, extension, playwrightRoot] = process.argv.slice(2).map((value) => fs.realpathSync(value));
assert(playwrightRoot, 'usage: node tests/e2e/desktop-web-attachment.cjs DESKTOP RPI EXTENSION WEB_FRONTEND_DIR');
const writable = process.env.WORK_DESKTOP_WEB_TEST_PROMPTS === '1';
const continuedPrompt = 'browser continuation through the original desktop host';
const continuedReply = 'Browser continuation reply from the original desktop host';
const { chromium } = createRequire(path.join(playwrightRoot, 'package.json'))('playwright');
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rpi-attach-e2e.'));
const agent = path.join(root, 'agent');
const project = path.join(root, 'project');
const socket = path.join(root, 'n.sock');
const control = randomBytes(32).toString('hex');
const password = randomBytes(16).toString('hex');
const first = 'Streaming prefix from the same desktop session';
const middle = 'and next desktop delta';
const end = 'and final desktop delta.';
const trusted = 'attachment.test';
for (const directory of [agent, project, path.join(root, 'home')]) fs.mkdirSync(directory);

function passed(label) { console.log(`PASS ${label}`); }

async function until(label, probe, milliseconds = 20000) {
  const deadline = Date.now() + milliseconds;
  do {
    const result = await probe();
    if (result) return result;
    await delay(100);
  } while (Date.now() < deadline);
  throw new Error(`Timed out waiting for ${label}`);
}

function call(url, route, body, headers = {}, method = body === undefined ? 'GET' : 'POST') {
  const options = url ? urlToHttpOptions(new URL(route, url)) : { socketPath: socket, path: route };
  const authenticated = url ? {} : { host: 'work-control.invalid', 'x-rpi-node-control': control };
  return new Promise((resolve, reject) => {
    const request = http.request({
      ...options, method, headers: { 'content-type': 'application/json', 'x-rpi-web': '1', ...authenticated, ...headers },
    }, (response) => {
      let text = '';
      response.setEncoding('utf8');
      response.on('data', (chunk) => { text += chunk; });
      response.on('end', () => {
        let value;
        try { value = JSON.parse(text); } catch { value = text; }
        resolve({ status: response.statusCode, value });
      });
      response.on('error', reject);
    });
    request.setTimeout(15000, () => request.destroy(new Error(`Request timed out: ${route}`)));
    request.on('error', reject);
    request.end(body === undefined ? undefined : JSON.stringify(body));
  });
}

async function api(route, body) {
  const result = await call(null, `/api/v1/${route}`, body);
  assert.equal(result.status, 200, `${route}: ${JSON.stringify(result.value)}`);
  return result.value;
}

function component(action, arguments_ = {}) {
  return api('components/rpi-http/call', { action, arguments: arguments_ });
}

function nodePids(ownerPid, session) {
  const scan = spawnSync('ps', ['-axww', '-o', 'pid=,ppid=,command='], {
    encoding: 'utf8', maxBuffer: 32 * 1024 * 1024,
  });
  if (scan.error || scan.status !== 0) throw new Error('Could not read the isolated native process IDs');
  const rows = scan.stdout.trim().split('\n').map((line) => line.match(/^\s*(\d+)\s+(\d+)\s+(.+)$/));
  return rows.filter((row) => row && Number(row[2]) === ownerPid &&
    row[3].includes('--mode rpc') && row[3].includes(`--session-id ${session}`),
  ).map((row) => Number(row[1]));
}

let stream;
let modelRequests = 0;
function chunk(content, finish = null) {
  stream.write(`data: ${JSON.stringify({ id: 'desktop-attachment-fixture', object: 'chat.completion.chunk',
    choices: [{ index: 0, delta: content ? { content } : {}, finish_reason: finish }] })}\n\n`);
}

const provider = http.createServer(async (request, response) => {
  try {
    assert.equal(request.url, '/v1/chat/completions');
    const buffers = [];
    for await (const part of request) buffers.push(part);
    const body = JSON.parse(Buffer.concat(buffers).toString());
    modelRequests++;
    if (modelRequests === 2 && writable) {
      assert(JSON.stringify(body.messages.at(-1)).includes(continuedPrompt));
      stream = response;
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      chunk(continuedReply);
      chunk('', 'stop');
      response.end('data: [DONE]\n\n');
      return;
    }
    assert.match(JSON.stringify(body), /desktop attachment streaming proof/);
    assert.equal(modelRequests, 1, 'browser unexpectedly started another model request');
    stream = response;
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    chunk(first);
    await delay(150);
    chunk(' ');
  } catch (error) {
    console.error('Model fixture:', error.message);
    response.destroy(error);
  }
});

async function main() {
  provider.listen(0, '127.0.0.1');
  await once(provider, 'listening');
  fs.writeFileSync(path.join(agent, 'models.json'), JSON.stringify({ providers: { fixture: {
    api: 'openai-completions', apiKey: 'loopback-model-fixture',
    baseUrl: `http://127.0.0.1:${provider.address().port}/v1`,
    models: [{ id: 'test', contextWindow: 131072, maxTokens: 256 }],
  } } }));
  fs.writeFileSync(path.join(agent, 'settings.json'), JSON.stringify({ defaultProvider: 'fixture', defaultModel: 'test', retry: { enabled: false } }));
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (/^(RPI_|WORK_)/.test(key) || /(_API_KEY|_AUTH_TOKEN|_PROXY)$/i.test(key)) delete env[key];
  }
  Object.assign(env, {
    HOME: path.join(root, 'home'), RPI_CODING_AGENT_DIR: agent,
    PARA_PI_DATA_DIR: path.join(root, 'node'), PARA_PI_PROJECTS_ROOT: root, PARA_PI_RPI_BIN: rpi,
    PARA_PI_LOCAL_CONTROL_ENDPOINT: socket, PARA_PI_WEB_LISTEN_PORT: '0', PARA_PI_HTTP_BIND: '127.0.0.1',
    PARA_PI_HTTP_PORT: '0', RPI_OFFLINE: '1', NO_PROXY: '127.0.0.1,localhost',
  });
  if (writable) env.PARA_PI_WEB_ALLOW_PROMPTS = '1';
  const log = fs.openSync(path.join(root, 'node.log'), 'w');
  const node = spawn(desktop, ['--para-pi-local-service'], { cwd: project, env, stdio: ['pipe', 'pipe', log] });
  fs.closeSync(log);
  node.stdin.write(`${control}\n`);
  const reader = readline.createInterface({ input: node.stdout });
  let browser;
  try {
    const [line] = await Promise.race([once(reader, 'line'), once(node, 'exit').then(([code]) => {
      throw new Error(`Desktop service exited at startup (${code})`);
    }), delay(20000, null, { ref: false }).then(() => { throw new Error('Desktop readiness timed out'); })]);
    assert.doesNotThrow(() => JSON.parse(line));
    const status = async () => (await component('status')).web;
    const initial = await component('status');
    assert.deepEqual(initial.webTrustedHosts, [], 'use a desktop binary built with attachment support');
    assert.equal(initial.web.listening, false);
    assert.equal(initial.web.enabled, false);
    await component('set-web-enabled', { enabled: true });
    const missing = await until('the missing extension diagnostic', async () => {
      const current = await status();
      return !current.starting && current.enabled && current;
    });
    assert.equal(missing.listening, false);
    assert.match(missing.status, /rpi-web/);
    await component('set-web-enabled', { enabled: false });
    const installed = JSON.parse(execFileSync(rpi, ['extension', 'install', 'rpi-web', '--path', extension, '--scope', 'global', '--version', '0.1.86-attachment-test'], { env, cwd: project, encoding: 'utf8', timeout: 15000 }));
    assert.equal(installed.data.resource.installed, true);
    const { project: registered } = await api('projects', { name: 'Attachment automation', path: project });
    const resources = await api(`projects/${registered.id}/native-resources`);
    assert(resources.resources.some((resource) => resource.kind === 'extension' && resource.scope === 'global' && resource.name === 'rpi-web' && resource.facts.installed), 'the desktop catalog should show the installed extension');
    passed('missing extension keeps Web unavailable; isolated installation appears in the desktop catalog');

    const { sessionId: session } = await api('sessions', { projectId: registered.id });
    const prefix = `sessions/${session}`;
    const snapshot = (includeLive = false) => api(`${prefix}/snapshot?limit=40${includeLive ? '&includeLive=true' : ''}`);
    const pidBefore = await until('the existing native session PID', () => {
      const pids = nodePids(node.pid, session);
      assert(pids.length <= 1, 'only one native host may own this session');
      return pids[0];
    });
    await api(`${prefix}/commands`, { type: 'prompt', message: 'desktop attachment streaming proof' });
    await until('a native streaming event before browser startup', async () => {
      const current = await snapshot(true);
      return current.events.some((event) => JSON.stringify(event).includes(first));
    });
    assert(!JSON.stringify((await snapshot()).messages).includes(first), 'the streamed prefix must not yet be persisted');

    const invalid = await call(null, '/api/v1/components/rpi-http/call', { action: 'configure', arguments: { webTrustedHosts: ['https://attachment.test/path'] } });
    assert(invalid.status >= 400, 'trust settings accepted a full URL');
    await component('configure', { newPassword: password, webTrustedHosts: [trusted, 'other-attachment.test:8443'] });
    assert.deepEqual((await component('status')).webTrustedHosts, [trusted, 'other-attachment.test:8443']);
    await component('set-web-enabled', { enabled: true });
    const attached = await until('rpi-web readiness', async () => {
      const current = await status();
      return current.listening && current.url;
    });
    assert.equal(new URL(attached).hostname, '127.0.0.1', 'trust settings must not rewrite Desktop links');
    assert.equal((await call(attached, '/', undefined, { Host: trusted })).status, 200);
    assert.equal((await call(attached, '/', undefined, { Host: 'untrusted.test' })).status, 403);
    assert.equal((await call(attached, '/api/v1/sessions')).status, 401);
    passed('real extension binds separately; trusted Host, public URL, and unauthenticated access behave independently');

    browser = await chromium.launch({ headless: true });
    const page = await browser.newPage();
    await page.addInitScript(() => localStorage.setItem('rpi-web-language', 'en'));
    const writes = [];
    page.on('request', (request) => {
      const route = new URL(request.url()).pathname;
      if (route.startsWith('/api/') && route !== '/api/v1/auth' && request.method() !== 'GET') writes.push(route);
    });
    const openUrl = new URL(attached);
    openUrl.searchParams.set('session', session);
    await page.goto(openUrl.toString());
    const input = page.locator('input[type=password]');
    await input.fill('wrong-password');
    await page.locator('form .login-submit').click();
    await page.locator('#login-error').waitFor({ timeout: 7000 });
    await input.fill(password);
    await page.locator('form .login-submit').click();
    const attachment = page.locator('.desktop-read-only').filter({ hasText: writable ? /^Desktop$/ : /^Desktop · Read-only$/ });
    await attachment.waitFor();
    await page.locator('.message.user .message-body').getByText('desktop attachment streaming proof', { exact: true }).waitFor();
    await page.getByText(first, { exact: false }).waitFor({ timeout: 8000 });
    assert.equal(await page.locator('.composer-area').count(), 0);
    chunk(middle);
    await delay(150);
    chunk(' ');
    const partial = `${first} ${middle}`;
    await page.getByText(partial, { exact: false }).waitFor();
    await page.reload();
    await page.getByText(partial, { exact: false }).waitFor();
    assert.equal(await page.getByText(partial, { exact: false }).count(), 1);
    assert.deepEqual(writes, []);
    passed('browser rejects a wrong password, hydrates the running turn, and reloads without duplicate messages or writes');

    await component('set-web-enabled', { enabled: false });
    await until('Web listener close', async () => {
      try { await call(attached, '/api/v1/health'); } catch (error) { return error.code === 'ECONNREFUSED'; }
      return false;
    });
    assert.deepEqual(nodePids(node.pid, session), [pidBefore]);
    assert.equal((await snapshot()).status, 'running');
    chunk(end);
    chunk('', 'stop');
    stream.end('data: [DONE]\n\n');
    await until('the desktop turn to settle after Web stops', async () => {
      const result = await snapshot();
      return result.status === 'ready' && JSON.stringify(result.messages).includes(`${partial} ${end}`);
    });
    assert.deepEqual(nodePids(node.pid, session), [pidBefore]);
    assert.equal((await api('sessions')).sessions.length, 1);
    passed('stopping Web leaves the original native host running and the desktop receives the completed reply');

    await component('set-web-enabled', { enabled: true });
    const priorWeb = await until('Web restarted', async () => (await status()).url);
    const replacement = randomBytes(16).toString('hex');
    await component('configure', { newPassword: replacement, webTrustedHosts: ['replacement.test'] });
    const changedWeb = await until('Web applied the advanced settings', async () => (await status()).url);
    assert.deepEqual((await component('status')).webTrustedHosts, ['replacement.test']);
    assert.equal((await call(changedWeb, '/', undefined, { Host: trusted })).status, 403);
    assert.equal((await call(changedWeb, '/', undefined, { Host: 'replacement.test' })).status, 200);
    assert.equal((await call(changedWeb, '/api/v1/auth', { password })).status, 401);
    assert.equal((await call(changedWeb, '/api/v1/auth', { password: replacement })).status, 200);
    if (priorWeb !== changedWeb) {
      await assert.rejects(call(priorWeb, '/api/v1/health'), { code: 'ECONNREFUSED' });
    }
    assert.deepEqual(nodePids(node.pid, session), [pidBefore]);
    passed('updating the password and trusted domains replaces only the Web listener');

    if (writable) {
      const resumed = new URL(changedWeb);
      resumed.searchParams.set('session', session);
      await page.goto(resumed.toString());
      await input.fill(replacement);
      await page.locator('form .login-submit').click();
      const composer = page.locator('form.composer-area');
      await composer.locator('textarea').fill(continuedPrompt);
      await composer.getByRole('button', { name: 'Send message', exact: true }).click();
      await page.getByText(continuedReply, { exact: true }).waitFor();
      const stored = await until('the browser turn to settle in the original desktop session', async () => {
        const result = await snapshot();
        return result.status === 'ready' && JSON.stringify(result.messages).includes(continuedReply) && result;
      });
      assert(JSON.stringify(stored.messages).includes(continuedPrompt));
      assert.deepEqual(writes, [`/api/v1/sessions/${session}/prompt`]);
      assert.equal(modelRequests, 2);
      assert.deepEqual(nodePids(node.pid, session), [pidBefore]);
      assert.equal((await api('sessions')).sessions.length, 1);
      passed('authenticated browser sends exactly once and sees the continuation in the original desktop host');
    }
  } catch (error) {
    console.error(`Evidence: ${root}`);
    if (browser) {
      const page = browser.contexts()[0]?.pages()[0];
      await page?.screenshot({ path: path.join(root, 'failure.png') }).catch(() => {});
    }
    throw error;
  } finally {
    await browser?.close().catch(() => {});
    stream?.end();
    node.stdin.end();
    if (node.exitCode === null) {
      await Promise.race([once(node, 'exit'), delay(12000, null, { ref: false })]);
      if (node.exitCode === null) node.kill('SIGTERM');
    }
    reader.close();
    provider.closeAllConnections();
    provider.close();
  }
}

main().catch((error) => { console.error(error); process.exitCode = 1; });
