// In-page stand-in for the Audiotool host, injected into out/preview.html.
// Runs the plugin's wasm on the main thread and plays it through Web Audio.
// Keys: A W S E D F T G Y H U J K O L = notes, Z / X = octave down / up.
(() => {
  const errors = [];
  window.addEventListener("error", (e) => { errors.push(String(e.message)); document.title = "ERR " + errors.join(" | "); });

  const PARAMS = __PREVIEW_PARAMS__;
  const bytes = Uint8Array.from(atob("__PREVIEW_WASM__"), (c) => c.charCodeAt(0));
  const K = { linear: 1, squared: 2, cubed: 3, sqrt: 0.5, cbrt: 1 / 3 };
  const clamp = (x, a, b) => Math.min(b, Math.max(a, x));
  const toPlain = (p, n) => {
    let v = p.curve === "exponential" ? Math.exp(Math.log(p.min) + n * Math.log(p.max / p.min)) : p.min + Math.pow(n, K[p.curve]) * (p.max - p.min);
    if (p.stepped || p.choices.length) v = clamp(p.min + Math.round((v - p.min) / p.step) * p.step, p.min, p.max);
    return v;
  };
  const toNorm = (p, v) => p.curve === "exponential" ? Math.log(v / p.min) / Math.log(p.max / p.min) : Math.pow((v - p.min) / (p.max - p.min), 1 / K[p.curve]);
  const norm = {};
  for (const p of PARAMS) norm[p.id] = toNorm(p, p.default);
  if (/speak/.test(location.search)) norm[21] = 1 / 3;
  let state = null;
  window.__spaceMeta = { initialParams: { ...norm } };

  const sr = 48000;
  let inInit = false, inState = false;
  const bufs = {};
  const dec = (ptr, len) => new TextDecoder().decode(new Uint8Array(mem.buffer, ptr, len));
  const env = {
    abort() { throw new Error("abort"); },
    hostExposeBuffer(np, nl, ptr, count) { if (!inInit) return 0; bufs[dec(np, nl)] = { ptr, count }; return 1; },
    getStateString(kp, kl, op, cap) {
      const k = dec(kp, kl);
      if (!state || !(k in state)) return -1;
      const v = state[k];
      const b = new TextEncoder().encode(typeof v === "string" ? v : JSON.stringify(v)).subarray(0, cap);
      new Uint8Array(mem.buffer, op, b.length).set(b);
      return b.length;
    },
    getStateInt(kp, kl, d) { const v = state && state[dec(kp, kl)]; return typeof v === "number" ? Math.trunc(v) : d; },
  };
  const inst = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
  const ex = inst.exports, mem = ex.memory;
  let ppq = 0, playing = false;
  function writeParams() {
    const dv = new DataView(mem.buffer);
    for (const p of PARAMS) dv.setFloat32(65536 + 4 * p.id, toPlain(p, norm[p.id]), true);
    dv.setFloat64(66048, 120, true);
    dv.setFloat64(66056, ppq, true);
    dv.setFloat64(66072, sr / 2, true);
    dv.setInt32(66104, playing ? 1 : 0, true);
  }
  writeParams();
  inInit = true; ex.init(sr); inInit = false;
  const base = mem.buffer.byteLength;
  mem.grow(1);
  const io = [base, base + 16384, base + 32768, base + 49152];
  const stateChanged = () => { inState = true; ex.onStateChanged && ex.onStateChanged(); inState = false; };

  function render(frames) {
    writeParams();
    ex.process(io[0], io[1], io[2], io[3], frames);
    if (playing) ppq += frames / (sr / 2);
    const f = new Float32Array(mem.buffer);
    return [f.subarray(io[2] / 4, io[2] / 4 + frames), f.subarray(io[3] / 4, io[3] / 4 + frames)];
  }

  window.IPlugSendMsg = (m) => {
    if (m.msg === "SPVFUI" && Number.isInteger(m.paramIdx) && norm[m.paramIdx] !== undefined && Number.isFinite(m.value)) {
      const p = PARAMS.find((q) => q.id === m.paramIdx);
      norm[p.id] = toNorm(p, toPlain(p, clamp(m.value, 0, 1)));
      setTimeout(() => window.SPVFD && window.SPVFD(p.id, norm[p.id]));
    } else if (m.msg === "vstSetCustomState") {
      state = typeof m.state === "string" ? JSON.parse(m.state) : m.state;
      stateChanged();
    } else if (m.msg === "vstGetCustomState") {
      setTimeout(() => window.__vstOnCustomState && window.__vstOnCustomState(state || undefined));
    }
  };

  let ctx = null, node = null;
  function startAudio() {
    if (ctx) return;
    ctx = new AudioContext({ sampleRate: sr });
    node = ctx.createScriptProcessor(1024, 0, 2);
    node.onaudioprocess = (e) => {
      const L = e.outputBuffer.getChannelData(0), R = e.outputBuffer.getChannelData(1);
      for (let o = 0; o < L.length; o += 256) {
        const [l, r] = render(256);
        L.set(l, o); R.set(r, o);
      }
    };
    node.connect(ctx.destination);
  }
  // Without audio (e.g. headless), keep the DSP running so the UI animates.
  setInterval(() => { if (!ctx) for (let i = 0; i < 6; i++) render(256); }, 33);
  setInterval(() => {
    const out = {};
    for (const [k, b] of Object.entries(bufs)) out[k] = Array.from(new Float32Array(mem.buffer, b.ptr, b.count));
    window.__vstOnProcessorBuffers && window.__vstOnProcessorBuffers(out);
  }, 33);

  const KEYS = "awsedftgyhujkolp";
  let octave = 4;
  const down = new Map();
  window.addEventListener("keydown", (e) => {
    if (e.repeat || e.target.tagName === "TEXTAREA") return;
    startAudio();
    if (e.key === "z") { octave = Math.max(1, octave - 1); return; }
    if (e.key === "x") { octave = Math.min(7, octave + 1); return; }
    if (e.key === " ") { playing = !playing; if (!playing) ex.reset && ex.reset(); e.preventDefault(); return; }
    const i = KEYS.indexOf(e.key.toLowerCase());
    if (i < 0 || down.has(e.key)) return;
    const note = 12 * (octave + 1) + i;
    down.set(e.key, note);
    ex.noteOn(note, 100);
  });
  window.addEventListener("keyup", (e) => {
    const note = down.get(e.key);
    if (note === undefined) return;
    down.delete(e.key);
    ex.noteOff(note);
  });
  window.addEventListener("pointerdown", startAudio, { once: true });
  if (/demo/.test(location.search)) { ex.noteOn(57, 100); ex.noteOn(64, 90); }
})();
