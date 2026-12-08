// Two ESP32-C6 emulators in two Web Workers, pumped frame-by-frame over the
// workers' radio154 ABI (see wasm/worker.js and thread-demo.html). The boot
// sequence mirrors web/emu.js exactly (init -> create -> load ... -> start),
// once per worker, with per-instance state: this page owns the medium.
//
// Buffer ownership: a worker posts each drained frame as a transferred
// ArrayBuffer, so the page owns it outright. It formats the hex for the
// status line first, then transfers that same buffer to the peer worker as
// the radio154 payload - no copy, and nothing else still needs it. Firmware
// images are likewise sliced per node before a load, because the load post
// transfers them and each emulator keeps its own copy.
const $ = (id) => document.getElementById(id);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const hexOf = (buf) => [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, '0')).join('');

// Loaded by numeric kind, as in web/emu.js's manifest KINDS.
const BOARD = 'waveshare-c6-lcd147';
const FILES = [
  [0, 'wasm/fw/esp32c6_rev0_rom.elf'],                    // rom (kind 0)
  [1, 'wasm/fw/public/c6-contiki-bootloader.bin'],        // bootloader (1)
  [2, 'wasm/fw/public/c6-contiki-ptable.bin'],            // ptable (2)
  [3, 'wasm/fw/public/c6-contiki.bin'],                   // app (3)
];
const url = (p) => new URL(p, import.meta.url);

const pump = { ab: 0, ba: 0 };

function renderPump() {
  $('pump-stats').textContent = `Pump: A → B ${pump.ab} · B → A ${pump.ba}`;
}

function showError(msg) {
  const el = $('error');
  el.hidden = !msg;
  el.textContent = msg || '';
}

const CONSOLE_CAP = 160_000;

class NodeLink {
  constructor(label, suffix, mac) {
    this.label = label;
    this.mac = mac;
    this.consoleEl = $(`console-${suffix}`);
    this.statusEl = $(`status-${suffix}`);
    this.worker = new Worker(url('wasm/worker.js'), { type: 'module' });
    this.worker.onmessage = (ev) => this.onMessage(ev.data);
    this.worker.onerror = (ev) => {
      this.append(`[worker error] ${ev.message || ev.type}\n`);
      this.setPhase('worker error');
    };
    this.peer = null;
    this.pending = new Map();
    this.inited = false;
    this.started = false;
    this.phase = 'not started';
    this.pace = null;
    this.resetCounters();
  }

  resetCounters() {
    this.tx = 0;
    this.rxOffered = 0;
    this.rc = { 0: 0, 3: 0, 4: 0, other: 0 };
    this.lastTx = null;   // {ch, len, hex} - last frame this node transmitted
    this.lastRx = null;   // {ch, len, hex} - last frame offered to this node's radio
    this.nextRadioId = 1;
  }

  setPhase(phase) {
    this.phase = phase;
    this.render();
  }

  render() {
    const pace = this.pace && this.pace.mips != null ? ` · ${this.pace.mips.toFixed(1)} Minsn/s` : '';
    const frame = (tag, f) => f
      ? `${tag} ch${f.ch} len${f.len} <span class="hex">${f.hex}</span>`
      : `${tag} —`;
    this.statusEl.innerHTML =
      `${this.phase} · tx ${this.tx} · rx offered ${this.rxOffered}` +
      ` · rc0 ${this.rc[0]} rc3 ${this.rc[3]} rc4 ${this.rc[4]}` +
      (this.rc.other ? ` rcOther ${this.rc.other}` : '') + pace +
      `<br>${frame('last tx:', this.lastTx)}<br>${frame('last rx:', this.lastRx)}`;
  }

  append(text) {
    const el = this.consoleEl;
    el.textContent += text;
    if (el.textContent.length > CONSOLE_CAP) el.textContent = el.textContent.slice(-120_000);
    el.scrollTop = el.scrollHeight;
  }

  post(msg, transfer = []) {
    this.worker.postMessage(msg, transfer);
  }

  // emu.js's ask(): post now, resolve when the matching reply arrives.
  ask(key, msg, transfer) {
    return new Promise((resolve) => { this.pending.set(key, resolve); this.post(msg, transfer); });
  }

  settle(key, value) {
    const resolve = this.pending.get(key);
    if (resolve) { this.pending.delete(key); resolve(value); }
  }

  async init(wasmBuf) {
    if (this.inited) return;
    this.setPhase('loading wasm…');
    // frameAck: the LCD board's display frames are acknowledged and dropped,
    // so the worker keeps at most the newest instead of flooding the page.
    const copy = wasmBuf.slice(0);
    const ready = this.ask('ready', { op: 'init', wasm: copy, frameAck: true }, [copy]);
    if (!(await ready)) throw new Error(`${this.label}: worker did not report ready`);
  }

  async prepare(wasmBuf, files) {
    await this.init(wasmBuf);
    this.setPhase('creating emulator…');
    const created = await this.ask('created', {
      // Distinct factory MACs per node (create.mac -> esp32sim_set_mac) so each radio
      // hears a peer, not itself; console 'usb' keeps the board's mirrored UART0/USB
      // console from printing every line twice.
      op: 'create', board: BOARD, flash_mb: 4, psram_mb: 0, jit: true, mac: this.mac, console: 'usb',
    });
    if (!created) throw new Error(`${this.label}: could not create emulator (board ${BOARD})`);
    for (const [kind, data] of files) {
      this.setPhase(`loading image kind ${kind}…`);
      const copy = data.slice(0);   // the load post transfers it; each node keeps its own
      const ok = await this.ask('load' + kind, { op: 'load', kind, data: copy }, [copy]);
      if (!ok) throw new Error(`${this.label}: failed to load image kind ${kind}`);
    }
    this.setPhase('loaded — waiting to start');
  }

  async start() {
    this.setPhase('starting…');
    const started = await this.ask('started', { op: 'start', appDirect: false });
    this.started = !!started;
    this.setPhase(started ? 'running' : 'boot failed (see console)');
    return started;
  }

  stop() {
    this.post({ op: 'stop' });
    this.started = false;
    this.setPhase('stopped');
  }

  onMessage(m) {
    if (m.ready) { this.inited = true; this.settle('ready', true); return; }
    if (m.created !== undefined) { this.settle('created', m.created); return; }
    if (m.loaded !== undefined) { this.settle('load' + m.loaded, m.ok); return; }
    if (m.started !== undefined) {
      this.started = !!m.started;
      this.settle('started', m.started);
      if (!m.started) { this.setPhase('boot failed: ' + (m.error || 'see console')); this.append('[boot failed] ' + (m.error || '') + '\n'); }
      return;
    }
    if (m.stopped !== undefined) {
      this.started = false;
      this.phase = m.stopped === 0 ? 'stopped' : `halted (code ${m.stopped})`;
      this.render();
      return;
    }
    if (m.text !== undefined) {
      // Worker text is the emulator's JSON out-channel: show serial only.
      // This board mirrors its console onto both the usb and uart0 sources;
      // appending both interleaves the same lines. run.html's default view
      // for this board is usb, so the panels follow it.
      try {
        const j = JSON.parse(m.text);
        if (j.t === 'serial' && (j.src === undefined || j.src === 'usb')) this.append(j.data || '');
        else if (j.t === 'board') this.setPhase(`running (${j.name})`);
      } catch { this.append(m.text); }
      return;
    }
    if (m.bin !== undefined) {
      if (m.ack) this.post({ op: 'frame-ack' });   // display frames: ack and drop
      return;
    }
    if (m.log !== undefined) { this.append(m.log + '\n'); return; }
    if (m.pace) { this.pace = m.pace; this.render(); return; }
    if (m.radio154Done !== undefined) {
      // m.radio154Done is the id this node was given with the frame; rc is
      // this node's answer (0 taken, 3 filtered/not listening, 4 wrong ch).
      if (m.rc === 0 || m.rc === 3 || m.rc === 4) this.rc[m.rc]++;
      else this.rc.other++;
      this.render();
      return;
    }
    if (m.radio154 !== undefined) {
      const buf = m.radio154;
      const ch = m.radio154Ch | 0;
      const frame = { ch, len: buf.byteLength, hex: hexOf(buf) };
      this.tx++;
      this.lastTx = frame;
      const peer = this.peer;
      if (peer) {
        peer.rxOffered++;
        peer.lastRx = frame;
        if (this.label === 'A') pump.ab++; else pump.ba++;
        const id = peer.nextRadioId++;
        // Ownership of buf is clear (transferred in, hex already taken):
        // hand the same buffer to the peer worker, with its channel.
        peer.post({ op: 'radio154', id, data: buf, rssi: -65, lqi: 255, ch }, [buf]);
        renderPump();
        peer.render();
      }
      this.render();
      return;
    }
  }
}

const nodes = [new NodeLink('A', 'a', '02:00:00:00:00:01'), new NodeLink('B', 'b', '02:00:00:00:00:02')];
nodes[0].peer = nodes[1];
nodes[1].peer = nodes[0];
nodes.forEach((n) => n.render());
renderPump();

let assets = null;
async function loadAssets() {
  if (assets) return assets;
  const wasmRes = await fetch(url('wasm/esp32sim.wasm'));
  if (!wasmRes.ok) {
    throw new Error(`wasm/esp32sim.wasm: ${wasmRes.status} — build the module with tools/wasm-build.sh, then reload this page`);
  }
  const wasm = await wasmRes.arrayBuffer();
  const files = [];
  for (const [kind, path] of FILES) {
    const r = await fetch(url(path));
    if (!r.ok) {
      throw new Error(`${path}: ${r.status} — firmware missing from this checkout (the public/ images are committed; the ROM ELF comes from tools/fetch-demo-assets.sh or the Pages workflow)`);
    }
    files.push([kind, await r.arrayBuffer()]);
  }
  assets = { wasm, files };
  return assets;
}

async function startBoth() {
  const startBtn = $('start'), stopBtn = $('stop');
  startBtn.disabled = true;
  stopBtn.disabled = true;
  showError('');
  pump.ab = pump.ba = 0;
  for (const n of nodes) { n.resetCounters(); n.pace = null; n.consoleEl.textContent = ''; n.render(); }
  renderPump();
  const overall = (s) => { $('overall').textContent = s; };
  try {
    overall('loading wasm and firmware…');
    const { wasm, files } = await loadAssets();
    overall('creating two ESP32-C6 emulators…');
    await Promise.all(nodes.map((n) => n.prepare(wasm, files)));
    overall('starting node A…');
    if (!(await nodes[0].start())) throw new Error('node A failed to boot (see its console)');
    // Same 1.3 s stagger as c6-contiki-net.json: two identical images booted
    // together would broadcast in lock-step and collide every time.
    overall('node A running — starting node B in 1.3 s (timer stagger)…');
    await sleep(1300);
    if (!(await nodes[1].start())) throw new Error('node B failed to boot (see its console)');
    overall('both nodes running — watch for tx count in both consoles and pump counters above');
    stopBtn.disabled = false;
  } catch (e) {
    console.error(e);
    showError(e.message);
    overall('failed — see the error line above (consoles may hold the worker log)');
    startBtn.disabled = false;
  }
}

$('start').addEventListener('click', () => { void startBoth(); });
$('stop').addEventListener('click', () => {
  nodes.forEach((n) => n.stop());
  $('start').disabled = false;
  $('stop').disabled = true;
  $('overall').textContent = 'stopped — press Start to boot both nodes again';
});
