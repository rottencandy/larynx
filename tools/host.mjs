// A small offline NXS host for testing .fmx plugins in Node.
import { readFileSync, writeFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";

export function loadFmx(path) {
  const doc = JSON.parse(readFileSync(path, "utf8"));
  const meta = typeof doc.metadata === "string" ? JSON.parse(doc.metadata) : doc.metadata;
  return {
    doc,
    params: meta.params,
    wasm: gunzipSync(Buffer.from(doc.wasm, "base64")),
    html: gunzipSync(Buffer.from(doc.html, "base64")).toString("utf8"),
  };
}

export function toPlain(p, n) {
  const k = { linear: 1, squared: 2, cubed: 3, sqrt: 0.5, cbrt: 1 / 3 }[p.curve];
  let v = p.curve === "exponential" ? Math.exp(Math.log(p.min) + n * Math.log(p.max / p.min)) : p.min + Math.pow(n, k) * (p.max - p.min);
  if (p.stepped || p.choices?.length) v = Math.min(p.max, Math.max(p.min, p.min + Math.round((v - p.min) / p.step) * p.step));
  return v;
}

export class Host {
  constructor(fmx, { sampleRate = 48000, state = null } = {}) {
    this.fmx = fmx;
    this.sr = sampleRate;
    this.state = state;
    this.buffers = {};
    this.values = new Map(fmx.params.map((p) => [p.id, p.default]));
    this.tempo = 120;
    this.ppq = 0;
    this.playing = false;
    const self = this;
    const env = {
      abort: () => { throw new Error("plugin called abort"); },
      hostExposeBuffer(namePtr, nameLen, ptr, count) {
        if (!self.inInit) return 0;
        const name = new TextDecoder().decode(new Uint8Array(self.mem.buffer, namePtr, nameLen));
        self.buffers[name] = { ptr, count };
        return 1;
      },
      getStateString(keyPtr, keyLen, outPtr, outCap) {
        if (!self.inState) throw new Error("getStateString outside onStateChanged");
        const key = new TextDecoder().decode(new Uint8Array(self.mem.buffer, keyPtr, keyLen));
        if (!self.state || !(key in self.state)) return -1;
        const v = self.state[key];
        const bytes = new TextEncoder().encode(typeof v === "string" ? v : JSON.stringify(v)).subarray(0, Math.max(0, outCap));
        new Uint8Array(self.mem.buffer, outPtr, bytes.length).set(bytes);
        return bytes.length;
      },
      getStateInt(keyPtr, keyLen, def) {
        const key = new TextDecoder().decode(new Uint8Array(self.mem.buffer, keyPtr, keyLen));
        const v = self.state?.[key];
        return typeof v === "number" ? Math.trunc(v) : def;
      },
    };
    const mod = new WebAssembly.Module(fmx.wasm);
    this.inst = new WebAssembly.Instance(mod, { env });
    this.ex = this.inst.exports;
    this.mem = this.ex.memory;
    this.writeParams();
    this.inInit = true;
    const t0 = performance.now();
    this.ex.init(sampleRate);
    this.initMs = performance.now() - t0;
    this.inInit = false;
    const base = this.mem.buffer.byteLength;
    this.mem.grow(1);
    this.io = { inL: base, inR: base + 16384, outL: base + 32768, outR: base + 49152 };
    if (this.state && this.ex.onStateChanged) this.setState(this.state);
  }

  setState(state) {
    this.state = state;
    this.inState = true;
    this.ex.onStateChanged?.();
    this.inState = false;
  }

  set(id, plain) { this.values.set(id, plain); }
  setNorm(id, n) { this.values.set(id, toPlain(this.fmx.params.find((p) => p.id === id), n)); }

  writeParams() {
    const dv = new DataView(this.mem.buffer);
    for (const [id, v] of this.values) {
      const p = this.fmx.params.find((q) => q.id === id);
      const snapped = p.stepped || p.choices?.length ? Math.min(p.max, Math.max(p.min, p.min + Math.round((v - p.min) / p.step) * p.step)) : v;
      dv.setFloat32(id < 64 ? 65536 + 4 * id : 69632 + 4 * (id - 64), snapped, true);
    }
    const spq = (60 / this.tempo) * this.sr;
    dv.setFloat64(66048, this.tempo, true);
    dv.setFloat64(66056, this.ppq, true);
    dv.setFloat64(66072, spq, true);
    dv.setInt32(66104, this.playing ? 1 : 0, true);
  }

  // Renders `frames` samples; `input` optionally fills the main input.
  block(frames, input) {
    this.writeParams();
    const f32 = new Float32Array(this.mem.buffer);
    const { inL, inR, outL, outR } = this.io;
    for (let i = 0; i < frames; i++) {
      const x = input ? input(i) : 0;
      f32[inL / 4 + i] = x;
      f32[inR / 4 + i] = x;
    }
    this.ex.process(inL, inR, outL, outR, frames);
    const l = f32.slice(outL / 4, outL / 4 + frames);
    const r = f32.slice(outR / 4, outR / 4 + frames);
    for (let i = 0; i < frames; i++) if (!Number.isFinite(l[i]) || !Number.isFinite(r[i])) throw new Error("non-finite output");
    if (this.playing) this.ppq += frames / ((60 / this.tempo) * this.sr);
    return [l, r];
  }

  buffer(name) {
    const b = this.buffers[name];
    return new Float32Array(this.mem.buffer, b.ptr, b.count);
  }

  // events: [{ t: seconds, on|off: key, vel, set: {id: plain}, state }]
  render(seconds, events = [], { blockSize = null, input = null } = {}) {
    const total = Math.round(seconds * this.sr);
    const L = new Float32Array(total), R = new Float32Array(total);
    const evs = [...events].sort((a, b) => a.t - b.t);
    let pos = 0, ei = 0, cpu = 0;
    let rng = 12345;
    const rand = () => ((rng = (rng * 1103515245 + 12345) >>> 0) / 4294967296);
    while (pos < total) {
      while (ei < evs.length && Math.round(evs[ei].t * this.sr) <= pos) {
        const e = evs[ei++];
        if (e.set) for (const [id, v] of Object.entries(e.set)) this.set(Number(id), v);
        if (e.state) this.setState(e.state);
        if ("play" in e) this.playing = e.play;
        this.writeParams();
        if ("off" in e) this.ex.noteOff(e.off);
        if ("on" in e) this.ex.noteOn(e.on, e.vel ?? 100);
        if (e.reset) this.ex.reset?.();
      }
      const next = ei < evs.length ? Math.round(evs[ei].t * this.sr) : total;
      let n = blockSize ?? 1 + Math.floor(rand() * 4096);
      n = Math.max(1, Math.min(n, next - pos, total - pos, 4096));
      const t0 = performance.now();
      const [l, r] = this.block(n, input ? (i) => input(pos + i) : null);
      cpu += performance.now() - t0;
      L.set(l, pos);
      R.set(r, pos);
      pos += n;
    }
    return { L, R, cpuMs: cpu, realtimeFactor: (seconds * 1000) / cpu };
  }
}

export function writeWav(path, L, R, sr) {
  const n = L.length;
  const buf = Buffer.alloc(44 + n * 4);
  buf.write("RIFF", 0); buf.writeUInt32LE(36 + n * 4, 4); buf.write("WAVE", 8);
  buf.write("fmt ", 12); buf.writeUInt32LE(16, 16); buf.writeUInt16LE(1, 20); buf.writeUInt16LE(2, 22);
  buf.writeUInt32LE(sr, 24); buf.writeUInt32LE(sr * 4, 28); buf.writeUInt16LE(4, 32); buf.writeUInt16LE(16, 34);
  buf.write("data", 36); buf.writeUInt32LE(n * 4, 40);
  for (let i = 0; i < n; i++) {
    buf.writeInt16LE(Math.round(Math.max(-1, Math.min(1, L[i])) * 32767), 44 + i * 4);
    buf.writeInt16LE(Math.round(Math.max(-1, Math.min(1, R[i])) * 32767), 46 + i * 4);
  }
  writeFileSync(path, buf);
}

// LPC-based formant estimate of a mono signal segment.
export function formants(x, sr, { order = 12, decim = Math.max(1, Math.round(sr / 12000)) } = {}) {
  const taps = 63, fc = 0.5 / decim * 0.9;
  const h = new Float64Array(taps);
  for (let i = 0; i < taps; i++) {
    const m = i - (taps - 1) / 2;
    const sinc = m === 0 ? 2 * fc : Math.sin(2 * Math.PI * fc * m) / (Math.PI * m);
    h[i] = sinc * (0.54 - 0.46 * Math.cos((2 * Math.PI * i) / (taps - 1)));
  }
  const y = [];
  for (let i = taps; i < x.length; i += decim) { let s = 0; for (let k = 0; k < taps; k++) s += h[k] * x[i - k]; y.push(s); }
  const fs = sr / decim;
  const N = y.length;
  const w = new Float64Array(N);
  for (let i = 1; i < N; i++) w[i] = (y[i] - 0.97 * y[i - 1]) * (0.54 - 0.46 * Math.cos((2 * Math.PI * i) / (N - 1)));
  const r = new Float64Array(order + 1);
  for (let k = 0; k <= order; k++) { let s = 0; for (let i = k; i < N; i++) s += w[i] * w[i - k]; r[k] = s; }
  const a = new Float64Array(order + 1); a[0] = 1;
  let e = r[0];
  for (let i = 1; i <= order; i++) {
    let acc = r[i];
    for (let j = 1; j < i; j++) acc += a[j] * r[i - j];
    const k = -acc / e;
    const prev = a.slice();
    for (let j = 1; j < i; j++) a[j] = prev[j] + k * prev[i - j];
    a[i] = k;
    e *= 1 - k * k;
  }
  const peaks = [];
  let prevM = 0, prev2 = 0;
  for (let f = 0; f < fs / 2; f += 5) {
    let re = 0, im = 0;
    for (let k = 0; k <= order; k++) { re += a[k] * Math.cos((2 * Math.PI * f * k) / fs); im -= a[k] * Math.sin((2 * Math.PI * f * k) / fs); }
    const mag = 1 / Math.hypot(re, im);
    if (prevM > prev2 && prevM > mag && f > 150) peaks.push(f - 5);
    prev2 = prevM; prevM = mag;
  }
  return peaks;
}
