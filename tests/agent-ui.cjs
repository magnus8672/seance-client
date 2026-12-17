// Browser-only Agent Bridge UI regression. IPC is mocked; this checks the
// webview's handling of sharing, agent-opened tabs and consent prompts, not
// the bridge's enforcement (that is covered by the Rust tests).
const { chromium } = require('playwright');
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');

// Injected before the app loads: a mocked Tauri IPC that records every call
// and lets the test emit backend events.
function installMock() {
  const callbacks = new Map(); const listeners = new Map(); let next = 0;
  window.calls = [];
  window.emitTest = (event, payload) => { for (const id of listeners.get(event) || []) callbacks.get(id)?.({ event, payload }); };
  window.__TAURI_INTERNALS__ = {
    transformCallback: fn => { const id = ++next; callbacks.set(id, fn); return id; },
    invoke: async (cmd, args) => {
      window.calls.push({ cmd, args });
      if (cmd === 'plugin:event|listen') { const l = listeners.get(args.event) || []; l.push(args.handler); listeners.set(args.event, l); return args.handler; }
      if (cmd === 'hosts_list' || cmd === 'hosts_save') return [];
      if (cmd === 'rdp_capabilities') return { smartcard: false };
      if (cmd === 'frame_endpoint') return `ws://127.0.0.1:${location.port}/frames`;
      if (cmd === 'agent_bridge_info') return { endpoint: 'http://127.0.0.1:47313/mcp', mode: 'autonomous', allow: [] };
      if (cmd === 'agent_share_state') return { shared: [], acks: [], ack_minutes: 15 };
      if (cmd === 'agent_accept_background') return Date.now() + 15 * 60_000;
      return null;
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
}

function serve(root) {
  const server = http.createServer((req, res) => {
    const file = path.resolve(root, '.' + (req.url === '/' ? '/index.html' : req.url.split('?')[0]));
    if (!file.startsWith(root + path.sep)) { res.writeHead(403).end(); return; }
    try {
      const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' };
      res.setHeader('Content-Type', types[path.extname(file)] || 'application/octet-stream');
      res.end(fs.readFileSync(file));
    } catch { res.writeHead(404).end(); }
  });
  const sockets = new Set();
  // accept the frame WebSocket and stay quiet: no pixels are needed here
  server.on('upgrade', (req, stream) => {
    const accept = createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    stream.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    sockets.add(stream);
    stream.on('error', () => {});
    stream.on('close', () => sockets.delete(stream));
  });
  return { server, sockets };
}

const opened = (id, name, protocol = 'vnc') => ({
  id, host: `192.0.2.${id}`, port: protocol === 'rdp' ? 3389 : 5900, username: null, protocol,
  rdp_auth: 'password', info: { name, width: 1280, height: 800, security: 'vnc-auth', encrypted: false },
});

(async () => {
  const { server, sockets } = serve(path.resolve(__dirname, '../dist'));
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const browser = await chromium.launch({ channel: 'msedge', headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1150, height: 780 } });
    const errors = [];
    page.on('pageerror', e => { errors.push(e.message); console.error('Browser error:', e.message); });
    await page.addInitScript(installMock);
    await page.goto(`http://127.0.0.1:${server.address().port}`);
    const calls = cmd => page.evaluate(c => window.calls.filter(x => x.cmd === c), cmd);
    const emit = (event, payload) => page.evaluate(([e, p]) => window.emitTest(e, p), [event, payload]);

    // 1. The panel is mounted on the connect screen, so prompts can show there.
    const bridge = page.getByRole('button', { name: /^Agent Bridge/ });
    await bridge.waitFor({ timeout: 5000 });

    // 2. A scope prompt shows what will happen, not just the tool name.
    await emit('agent-consent-request', {
      id: 7, tool: 'open_saved_host', agent: 'claude-code #ab12', tab: null,
      detail: 'open a new RDP connection to LAB-DC (192.0.2.5:3389) with its saved credentials, shared with agents',
    });
    const prompt = page.locator('.consent-modal');
    await prompt.waitFor();
    assert.match(await prompt.innerText(), /claude-code #ab12 wants to open a new RDP connection to LAB-DC/);
    await prompt.getByRole('button', { name: 'Allow' }).click();
    assert.deepEqual((await calls('agent_consent_respond')).at(-1).args, { id: 7, approved: true });
    await prompt.waitFor({ state: 'detached' });

    // 3. A prompt the backend timed out leaves the queue.
    await emit('agent-consent-request', { id: 8, tool: 'screenshot', agent: 'codex #cd34', tab: null, detail: null });
    await prompt.waitFor();
    await emit('agent-consent-closed', { id: 8 });
    await prompt.waitFor({ state: 'detached' });

    // 4. An agent-opened tab with nothing else open becomes the viewed tab.
    await emit('agent-session-opened', opened(1, 'LAB-DC', 'rdp'));
    await emit('agent-share-changed', { shared: [1], acks: [], ack_minutes: 15 });
    const tab1 = page.locator('.tab', { hasText: 'LAB-DC' });
    await tab1.waitFor();
    await page.waitForFunction(() => window.calls.some(c => c.cmd === 'set_active' && c.args.id === 1));
    assert.equal(await tab1.locator('.tab-agent').count(), 1);

    // 5. A second agent-opened tab never steals the operator's view.
    await emit('agent-session-opened', opened(2, 'LAB-WS01'));
    const tab2 = page.locator('.tab', { hasText: 'LAB-WS01' });
    await tab2.waitFor();
    await page.waitForTimeout(100);
    assert.match(await tab1.getAttribute('class'), /tab-active/);
    assert.doesNotMatch(await tab2.getAttribute('class'), /tab-active/);
    assert.equal((await calls('set_active')).some(c => c.args.id === 2), false);
    assert.equal(await tab2.locator('.tab-agent').count(), 0);

    // 6. Sharing from the panel goes to the backend; the backend's event is the truth.
    await bridge.click();
    const panel = page.locator('.agent-panel');
    await panel.waitFor();
    await panel.getByRole('checkbox', { name: /LAB-WS01/ }).check();
    assert.deepEqual((await calls('set_shared')).at(-1).args, { id: 2, shared: true });
    await emit('agent-share-changed', { shared: [1, 2], acks: [], ack_minutes: 15 });
    await tab2.locator('.tab-agent').waitFor();

    // 7. Autonomous with several shared tabs: each needs its own acceptance.
    const warnings = panel.locator('.agent-bg-warn');
    assert.equal(await warnings.count(), 2);
    await warnings.first().getByRole('button', { name: /I accept/ }).click();
    assert.deepEqual((await calls('agent_accept_background')).at(-1).args, { tab: 1 });
    await emit('agent-share-changed', { shared: [1, 2], acks: [{ tab: 1, expires: Date.now() + 900_000 }], ack_minutes: 15 });
    await page.waitForFunction(() => document.querySelectorAll('.agent-bg-warn').length === 1);
    assert.match(await panel.innerText(), /Unattended actions accepted on LAB-DC/);

    // 8. The duration setting is a backend call.
    await panel.getByRole('combobox').selectOption('60');
    assert.deepEqual((await calls('agent_set_ack_minutes')).at(-1).args, { minutes: 60 });

    const out = path.resolve(__dirname, '../src-tauri/target/ui-check'); fs.mkdirSync(out, { recursive: true });
    await page.screenshot({ path: path.join(out, 'agent-panel.png') });
    assert.deepEqual(errors, []);
    console.log('PASS: panel on connect screen, scope prompt detail, prompt timeout, agent-opened tabs keep focus, share toggles, per-tab acceptance, duration');
  } finally { await browser.close(); for (const s of sockets) s.destroy(); await new Promise(resolve => server.close(resolve)); }
})().catch(e => { console.error(e); process.exit(1); });
