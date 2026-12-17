// Browser-only UI regression. IPC is mocked; this does not qualify RDP transport.
const { chromium } = require('playwright');
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');

function wsFrame(data, opcode = 2, final = true) {
  const header = Buffer.alloc(data.length < 126 ? 2 : data.length < 65536 ? 4 : 10);
  header[0] = (final ? 128 : 0) | opcode;
  header[1] = data.length < 126 ? data.length : data.length < 65536 ? 126 : 127;
  if (header.length === 4) header.writeUInt16BE(data.length, 2);
  if (header.length === 10) header.writeBigUInt64BE(BigInt(data.length), 2);
  return Buffer.concat([header, data]);
}
function atomic(rects) {
  const header = Buffer.alloc(11); header[0] = 5; header.writeUInt32LE(1, 1);
  header.writeUInt16LE(3840, 5); header.writeUInt16LE(2160, 7); header.writeUInt16LE(rects.length, 9);
  return Buffer.concat([header, ...rects.map(([x, y, w, h, color]) => {
    const data = Buffer.alloc(8 + w * h * 4);
    [x, y, w, h].forEach((v, i) => data.writeUInt16LE(v, i * 2));
    for (let i = 8; i < data.length; i += 4) { data[i] = color; data[i + 3] = 255; }
    return data;
  })]);
}

(async () => {
  const root = path.resolve(__dirname, '../dist');
  const server = http.createServer((req, res) => {
    const file = path.resolve(root, '.' + (req.url === '/' ? '/index.html' : req.url.split('?')[0]));
    if (!file.startsWith(root + path.sep)) { res.writeHead(403).end(); return; }
    try {
      const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' };
      res.setHeader('Content-Type', types[path.extname(file)] || 'application/octet-stream');
      res.end(fs.readFileSync(file));
    } catch { res.writeHead(404).end(); }
  });
  let socket;
  const sockets = new Set();
  server.on('upgrade', (req, stream) => {
    const accept = createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    stream.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    socket = stream; sockets.add(stream);
    stream.on('data', data => { if ((data[0] & 15) === 8) stream.end(wsFrame(Buffer.alloc(0), 8)); });
    stream.on('error', () => {});
    stream.on('close', () => sockets.delete(stream));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const browser = await chromium.launch({ channel: 'msedge', headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1150, height: 780 } });
    const errors = [];
    page.on('pageerror', e => { errors.push(e.message); console.error('Browser error:', e.message); });
    await page.addInitScript(() => {
      const callbacks = new Map(); const listeners = new Map(); let next = 0; let pending;
      window.calls = [];
      let audioMuted = false;
      window.emitTest = (event, payload) => { for (const id of listeners.get(event) || []) callbacks.get(id)?.({ event, payload }); };
      window.__TAURI_INTERNALS__ = {
        transformCallback: fn => { const id = ++next; callbacks.set(id, fn); return id; },
        invoke: async (cmd, args) => {
          window.calls.push({ cmd, args });
          if (cmd === 'rdp_capabilities') return { smartcard: true };
          if (cmd === 'rdp_set_audio_muted') audioMuted = args.muted;
          if (cmd === 'rdp_audio_state' || cmd === 'rdp_set_audio_muted') return { supported: true, muted: audioMuted, status: 1 };
          if (cmd === 'plugin:event|listen') { const l = listeners.get(args.event) || []; l.push(args.handler); listeners.set(args.event, l); return args.handler; }
          if (cmd === 'hosts_list' || cmd === 'hosts_save') return [];
          if (cmd === 'frame_endpoint') return `ws://127.0.0.1:${location.port}/frames`;
          if (cmd === 'agent_bridge_info') return { endpoint: 'test', mode: 'ask', allow: [] };
          if (cmd === 'connect') {
            setTimeout(() => window.emitTest('rdp-trust-request', { id: 'request-1', host: args.host, port: args.port, fingerprint: Array(32).fill('AB').join(':') }), 20);
            return new Promise((resolve, reject) => { pending = { resolve, reject, args }; });
          }
          if (cmd === 'rdp_trust_respond') {
            if (args.approved) pending.resolve({ id: 1, info: { name: pending.args.host, width: 3840, height: 2160, security: 'rdp-nla-tofu', encrypted: true } });
            else pending.reject('Trust rejected');
          }
        }
      };
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    });
    await page.goto(`http://127.0.0.1:${server.address().port}`);
    await page.getByLabel('Protocol', { exact: true }).selectOption('rdp', { timeout: 5000 }).catch(async e => { console.error(await page.locator('body').innerText()); throw e; });
    assert.equal(await page.getByLabel('Port', { exact: true }).inputValue(), '3389');
    await page.getByLabel('Host', { exact: true }).fill('test-tower');
    await page.getByLabel('Username', { exact: true }).fill('TEST\\operator');
    await page.getByLabel('Password', { exact: true }).fill('test-only-password');
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await page.getByRole('dialog').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Reject', exact: true }).evaluate(el => document.activeElement === el), true);
    const out = path.resolve(__dirname, '../src-tauri/target/ui-check'); fs.mkdirSync(out, { recursive: true });
    await page.screenshot({ path: path.join(out, 'rdp-trust.png') });
    await page.getByRole('button', { name: 'Trust and connect', exact: true }).click();
    await page.locator('canvas').waitFor();
    const canvas = page.locator('canvas');
    assert.equal(await canvas.evaluate(c => getComputedStyle(c).cursor), 'default');
    assert.deepEqual(await canvas.evaluate(c => [c.width, c.height]), [3840, 2160]);
    await page.keyboard.press('Control+c');
    const calls = await page.evaluate(() => window.calls);
    assert(calls.some(c => c.cmd === 'connect' && c.args.protocol === 'rdp' && c.args.width === 3840 && c.args.height === 2160));
    assert(calls.some(c => c.cmd === 'send_key' && c.args.code === 'KeyC'));
    const mute = page.getByRole('checkbox', { name: 'Mute audio' });
    await mute.check();
    await page.waitForFunction(() => window.calls.some(c => c.cmd === 'rdp_set_audio_muted' && c.args.sessionId === 1 && c.args.muted));
    const inputBeforeMute = await page.evaluate(() => window.calls.filter(c => c.cmd === 'send_key').length);
    await mute.press('Space');
    await page.waitForFunction(() => window.calls.some(c => c.cmd === 'rdp_set_audio_muted' && !c.args.muted));
    assert.equal(await page.evaluate(() => window.calls.filter(c => c.cmd === 'send_key').length), inputBeforeMute);
    // Real WebSocket fragmentation: no strips may appear until the whole message arrives.
    const colors = () => canvas.evaluate(c => {
      const ctx = c.getContext('2d');
      return [ctx.getImageData(0, 0, 1, 1).data[0], ctx.getImageData(3839, 2159, 1, 1).data[0]];
    });
    const packet = atomic([[0, 0, 128, 128, 93], [3712, 2048, 128, 112, 181]]);
    const split = 11 + 8 + 128 * 128 * 4;
    socket.write(wsFrame(packet.subarray(0, split), 2, false));
    await page.waitForTimeout(200);
    assert.deepEqual(await colors(), [0, 0]);
    socket.write(wsFrame(packet.subarray(split), 0, true));
    await page.waitForFunction(() => document.querySelector('canvas').getContext('2d').getImageData(3839, 2159, 1, 1).data[0] === 181);
    assert.deepEqual(await colors(), [93, 181]);
    await page.screenshot({ path: path.join(out, 'rdp-atomic-update.png') });
    socket.write(wsFrame(atomic([[0, 0, 3840, 2160, 47]])));
    await page.waitForFunction(() => document.querySelector('canvas').getContext('2d').getImageData(3839, 2159, 1, 1).data[0] === 47);
    assert.deepEqual(await colors(), [47, 47]);
    // Cursor updates use their own opcodes and must not repaint the desktop.
    const cursor = Buffer.alloc(13 + 8); cursor[0] = 2; cursor.writeUInt32LE(1, 1);
    [1, 0, 2, 1].forEach((v, i) => cursor.writeUInt16LE(v, 5 + i * 2));
    Buffer.from([255,0,0,255,0,0,0,0]).copy(cursor, 13);
    socket.write(wsFrame(cursor));
    await page.waitForFunction(() => document.querySelector('canvas').style.cursor.includes('data:image/png'));
    assert.match(await canvas.evaluate(c => c.style.cursor), /1 0, default$/);
    const hiddenCursor = Buffer.alloc(13); hiddenCursor[0] = 2; hiddenCursor.writeUInt32LE(1, 1);
    socket.write(wsFrame(hiddenCursor));
    await page.waitForFunction(() => document.querySelector('canvas').style.cursor === 'none');
    const defaultCursor = Buffer.alloc(5); defaultCursor[0] = 4; defaultCursor.writeUInt32LE(1, 1);
    socket.write(wsFrame(defaultCursor));
    await page.waitForFunction(() => document.querySelector('canvas').style.cursor === 'default');
    assert.deepEqual(await colors(), [47, 47]);
    const rect = Buffer.alloc(17); rect[0] = 0; rect.writeUInt32LE(1, 1);
    [1, 0, 1, 1].forEach((v, i) => rect.writeUInt16LE(v, 5 + i * 2));
    rect[13] = 77; rect[16] = 255;
    const copy = Buffer.alloc(17); copy[0] = 1; copy.writeUInt32LE(1, 1);
    [2, 0, 1, 1, 1, 0].forEach((v, i) => copy.writeUInt16LE(v, 5 + i * 2));
    socket.write(wsFrame(rect)); socket.write(wsFrame(copy));
    await page.waitForFunction(() => document.querySelector('canvas').getContext('2d').getImageData(2, 0, 1, 1).data[0] === 77);
    const refreshes = await page.evaluate(() => window.calls.filter(c => c.cmd === 'request_update').length);
    // Invalid late rectangles must not partially paint the valid first rectangle.
    const invalid = atomic([[0, 0, 1, 1, 255], [3839, 0, 2, 1, 255]]);
    socket.write(wsFrame(invalid));
    await page.waitForTimeout(200);
    assert.deepEqual(await colors(), [47, 47]);
    await page.waitForFunction(n => window.calls.filter(c => c.cmd === 'request_update').length > n, refreshes);
    await page.evaluate(() => window.emitTest('rdp-performance', { id: 1, periodMs: 1000, networkBytes: 1e6, localBytes: 8e6, publications: 27, decodeMs: 180, prepareMs: 15, enqueueMs: 30 }));
    await page.getByText('27 updates/s', { exact: true }).waitFor();
    const statsButton = page.getByRole('button', { name: 'RDP performance statistics', exact: true });
    const statsPanel = page.getByRole('dialog', { name: 'RDP performance statistics', exact: true });
    assert.equal(await statsButton.getAttribute('title'), null);
    const beforeStatsRelease = await page.evaluate(() => window.calls.filter(c => c.cmd === 'release_input').length);
    await statsButton.click();
    await statsPanel.waitFor();
    assert(await page.evaluate(n => window.calls.filter(c => c.cmd === 'release_input' && c.args.sessionId === 1).length > n, beforeStatsRelease));
    assert.equal(await statsButton.getAttribute('aria-expanded'), 'true');
    assert.match(await statsPanel.innerText(), /Validate \+ decode: 180.0 ms\/s/);
    await page.mouse.move(10, 750);
    await page.evaluate(() => window.dispatchEvent(new Event('blur')));
    assert(await statsPanel.isVisible(), 'stats persist after pointer movement and window blur');
    await page.evaluate(() => {
      window.emitTest('rdp-native-decode', { id: 1, periodMs: 1000, decodeMs: 123, graphicsStatus: 63, codec: 15 });
      window.emitTest('rdp-performance', { id: 1, periodMs: 1000, localBytes: 8e6, publications: 59, enqueueMs: 30, backend: 'FreeRDP / OpenH264', codec: 15 });
    });
    const nativeStats = page.getByText('59 updates/s', { exact: true });
    await nativeStats.waitFor();
    assert.match(await statsPanel.innerText(), /FreeRDP \/ OpenH264; codec AVC444v2/);
    assert.match(await statsPanel.innerText(), /Protocol poll \(excludes async GFX\): 123.0 ms\/s/);
    assert.doesNotMatch(await statsPanel.innerText(), /RDP payload:/);
    await page.evaluate(() => {
      window.emitTest('rdp-native-decode', { id: 1, periodMs: 1000, decodeMs: 0, graphicsStatus: 63, codec: 0 });
      window.emitTest('rdp-performance', { id: 1, periodMs: 1000, localBytes: 0, publications: 0, enqueueMs: 0, backend: 'FreeRDP / OpenH264', codec: 0 });
    });
    const idleStats = page.getByText('0 updates/s', { exact: true });
    await idleStats.waitFor();
    assert.match(await statsPanel.innerText(), /codec GFX uncompressed/);
    assert.match(await statsPanel.innerText(), /H.264 command observed: yes/);
    assert.match(await statsPanel.innerText(), /Last non-idle publication sample: 59.0 updates\/s; 8.0 MB\/s/);
    await page.evaluate(() => window.emitTest('rdp-native-decode', { id: 1, periodMs: 1000, decodeMs: 0, graphicsStatus: 3, codec: 0 }));
    await page.waitForFunction(() => document.querySelector('.rdp-performance-details').textContent.includes('GFX: not opened'));
    assert.match(await statsPanel.innerText(), /no GFX surface command observed/);
    assert.match(await statsPanel.innerText(), /H.264 command observed: no/);
    await page.evaluate(() => window.emitTest('rdp-native-health', {
      id: 1, pollAgeMs: 5100, counters: { polls: 700, inputSent: 12, inputFailed: 0,
        surfaceCommands: 40, framesCompleted: 2, snapshots: 2, gfxStage: 1,
        lastError: 0, graphicsStatus: 31, codec: 8,
        gfxAcksSent: 2, gfxAckFrame: 73, gfxAckDecoded: 2, gfxCapsVersion: 0xA0400,
        audio: { formats: 8, compatible: 2, packets: 125, receivedBytes: 2000000,
          writtenBytes: 1800000, completedBuffers: 230, mutedDrops: 3, queueDrops: 1,
          invalidDrops: 0, error: 0, bits: 16, muted: 0, volume: 4294967295, status: 1, sampleRate: 44100 } },
    }));
    await page.waitForFunction(() => document.querySelector('.rdp-performance-details').textContent.includes('5.1 s since observed progress'));
    assert.match(await statsPanel.innerText(), /codec ClearCodec/);
    assert.match(await statsPanel.innerText(), /12 accepted by FreeRDP; 0 failed/);
    assert.match(await statsPanel.innerText(), /40 commands; 2 completed frames; 2 snapshots/);
    assert.match(await statsPanel.innerText(), /GFX ACKs submitted: 2; last frame 73; decoded total 2/);
    assert.match(await statsPanel.innerText(), /GFX capability version: 0xa0400; network profile: LAN \(no autodetect\)/);
    assert.match(await statsPanel.innerText(), /Graphics stage: decode; last error: 0x00000000/);
    assert.match(await statsPanel.innerText(), /formats 2\/8 compatible; PCM 16-bit \/ 44100 Hz/);
    assert.match(await statsPanel.innerText(), /Audio received: 125 packets \/ 2.00 MB; written to Windows: 1.80 MB/);
    assert.match(await statsPanel.innerText(), /Audio effective mute: no; remote volume: 0xffffffff; WinMM error: 0/);
    assert.match(await statsPanel.innerText(), /Activation focus synchronized: not yet/);
    await page.evaluate(() => window.emitTest('rdp-native-health', {
      id: 1, pollAgeMs: 5100, counters: { polls: 700, inputSent: 12, inputFailed: 0,
        surfaceCommands: 40, framesCompleted: 2, snapshots: 2, gfxStage: 1,
        lastError: 0, graphicsStatus: 95, codec: 8,
        gfxAcksSent: 2, gfxAckFrame: 73, gfxAckDecoded: 2, gfxCapsVersion: 0xA0400 },
    }));
    await page.waitForFunction(() => document.querySelector('.rdp-performance-details').textContent.includes('Activation focus synchronized: yes'));
    // A health sample from a different session cannot replace this session's evidence.
    await page.evaluate(() => window.emitTest('rdp-native-health', { id: 2, pollAgeMs: 0, counters: {} }));
    assert.match(await statsPanel.innerText(), /5.1 s since observed progress/);
    const inputCount = () => page.evaluate(() => window.calls.filter(c => c.cmd === 'send_key' || c.cmd === 'send_pointer').length);
    const beforeLocalKeys = await inputCount();
    await statsPanel.focus();
    await page.keyboard.press('Control+c');
    await page.keyboard.press('Escape');
    await statsPanel.waitFor({ state: 'hidden' });
    assert.equal(await statsButton.getAttribute('aria-expanded'), 'false');
    assert.equal(await statsButton.evaluate(el => document.activeElement === el), true);
    await page.keyboard.press('Enter');
    await statsPanel.waitFor();
    await page.getByRole('button', { name: 'Close performance statistics', exact: true }).click();
    await statsPanel.waitFor({ state: 'hidden' });
    assert.equal(await inputCount(), beforeLocalKeys, 'panel keyboard/click controls stay local');
    await statsButton.click();
    await statsPanel.waitFor();
    // Nonmodal: outside clicks still reach the session, without dismissing stats.
    await canvas.click({ position: { x: 10, y: 10 } });
    assert(await statsPanel.isVisible());
    const beforeEscape = await inputCount();
    await page.keyboard.press('Escape');
    await statsPanel.waitFor({ state: 'hidden' });
    assert.equal(await inputCount(), beforeEscape, 'Escape remains local even from the remote canvas');
    await statsButton.click();
    for (const size of [{ width: 1150, height: 780 }, { width: 3840, height: 2400 }, { width: 360, height: 640 }, { width: 640, height: 480 }]) {
      await page.setViewportSize(size);
      const box = await statsPanel.boundingBox();
      assert(box.x >= 0 && box.y >= 0 && box.x + box.width <= size.width && box.y + box.height <= size.height);
      assert(await statsPanel.evaluate(el => el.scrollWidth <= el.clientWidth));
      assert(await page.getByRole('button', { name: 'Close performance statistics', exact: true }).isVisible());
      await page.screenshot({ path: path.join(out, `rdp-stats-${size.width}.png`) });
    }
    await page.getByRole('button', { name: 'Close performance statistics', exact: true }).click();
    await page.setViewportSize({ width: 640, height: 480 });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    const disconnectBox = await page.getByRole('button', { name: 'Disconnect', exact: true }).boundingBox();
    assert(disconnectBox.x + disconnectBox.width <= 640);
    await page.screenshot({ path: path.join(out, 'rdp-session-640.png') });
    await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
    for (const size of [{ width: 1150, height: 780 }, { width: 640, height: 480 }, { width: 3840, height: 2400 }]) {
      await page.setViewportSize(size);
      await page.getByRole('button', { name: 'Connect', exact: true }).scrollIntoViewIfNeeded();
      assert(await page.getByRole('button', { name: 'Connect', exact: true }).isVisible());
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await page.screenshot({ path: path.join(out, `rdp-form-${size.width}.png`) });
    }
    await page.getByLabel('Authentication', { exact: true }).selectOption('smartcard');
    assert.equal(await page.getByLabel('Password', { exact: true }).count(), 0);
    assert.equal(await page.getByRole('checkbox', { name: /Remember password/ }).count(), 0);
    await page.getByLabel('Username', { exact: true }).fill('');
    await page.getByLabel('Host', { exact: true }).fill('desktop.lab.example');
    const consent = page.getByRole('checkbox', { name: /Allow .* to use local smartcards/ });
    const beforeConsent = await page.evaluate(() => window.calls.filter(c => c.cmd === 'connect').length);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    assert.equal(await page.evaluate(() => window.calls.filter(c => c.cmd === 'connect').length), beforeConsent);
    await consent.check();
    await page.getByLabel('Host', { exact: true }).fill('other.lab.example');
    assert.equal(await consent.isChecked(), false);
    await consent.check();
    await page.screenshot({ path: path.join(out, 'rdp-smartcard-form.png') });
    for (const size of [{ width: 360, height: 640 }, { width: 1150, height: 780 }]) {
      await page.setViewportSize(size);
      await consent.scrollIntoViewIfNeeded();
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      assert.equal(await consent.evaluate(el => getComputedStyle(el.parentElement).flexDirection), 'row');
      await page.screenshot({ path: path.join(out, `rdp-smartcard-form-${size.width}.png`) });
    }
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await page.getByRole('dialog').waitFor();
    const authCall = await page.evaluate(() => window.calls.filter(c => c.cmd === 'connect').at(-1));
    assert.equal(authCall.args.rdpAuth, 'smartcard');
    assert.equal(authCall.args.smartcardConsent, true);
    assert.equal(authCall.args.password, null);
    await page.getByRole('button', { name: 'Reject', exact: true }).click();
    await consent.waitFor();
    assert.equal(await consent.isChecked(), false);
    assert.deepEqual(errors, []);
    console.log('PASS: protocol/trust/input/layout, atomic fragmented WebSocket delivery, malformed batch rejection, performance counters, smartcard consent');
  } finally { await browser.close(); for (const stream of sockets) stream.destroy(); await new Promise(resolve => server.close(resolve)); }
})().catch(e => { console.error(e); process.exit(1); });
