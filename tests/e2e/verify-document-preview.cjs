// Exercise the desktop's actual srcdoc policy without loading a project or a plugin.
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {createRequire} = require('node:module');
const {join} = require('node:path');
const {chromium} = createRequire(require.resolve('../../tools/package.json'))('playwright');
const bridge = readFileSync(join(__dirname, '../../apps/work-desktop/src/plugins/panel_bridge.js'), 'utf8');
const report = `<!doctype html><style>h1{color:teal}</style><h1>Report</h1>
    <p><img id="chart" alt="Chart" src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="></p>
    <img id="external" src="https://example.invalid/image.png"><output></output>
    <script>
        document.querySelector('output').textContent = '42';
        fetch('https://example.invalid/read').catch(() => {});
        addEventListener('message', event => document.body.dataset.port = String(event.ports.length));
        parent.postMessage({type:'rpi-component-ready', protocol:1}, '*');
    </script>`;

async function check(browser, mode) {
    const page = await browser.newPage();
    const requests = [];
    await page.route('**/*', route => {
        requests.push(route.request().url());
        return route.abort();
    });
    // Give the sandbox the same parent origin as the embedded WebView2 host.
    // Serve the shell in memory. Every other request still hits the blocker above.
    const entry = 'https://work-inspector.invalid/';
    await page.route(entry, route => route.fulfill({contentType: 'text/html', body: '<body></body>'}), {times: 1});
    await page.goto(entry);
    await page.evaluate(mode => {
        window.received = [];
        window.webkit = {messageHandlers: {workInspectorPanel: {postMessage: value => window.received.push(value)}}};
        if (mode !== 'plugin') window.workDocumentScripts = mode === 'interactive';
    }, mode);
    await page.addScriptTag({content: bridge});
    await page.evaluate(html => window.workInspectorPanelMount(html), report);
    await page.waitForFunction(() => window.received.includes('ready'));
    const frame = page.frames()[1];
    assert.deepEqual(await frame.locator('#chart').evaluate(img => [img.naturalWidth, img.naturalHeight]), [1, 1]);
    assert.equal(await frame.locator('#external').evaluate(img => img.naturalWidth), 0);
    assert.equal(await frame.locator('h1').evaluate(h => getComputedStyle(h).color), 'rgb(0, 128, 128)');
    assert.equal(await frame.locator('output').textContent(), mode === 'static' ? '' : '42');
    if (mode === 'plugin') await frame.waitForFunction(() => document.body.dataset.port);
    assert.equal(await frame.locator('body').getAttribute('data-port'), mode === 'plugin' ? '1' : null);
    assert.equal(await frame.evaluate(() => window.origin), 'null');
    assert.deepEqual(requests, []);
    await page.close();
}

(async () => {
    const browser = await chromium.launch({executablePath: process.env.CHROME_PATH || undefined});
    try {
        for (const mode of ['static', 'interactive', 'plugin']) await check(browser, mode);
    } finally {
        await browser.close();
    }
})().catch(error => { console.error(error); process.exitCode = 1; });
