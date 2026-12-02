// Offline tests + demo renders. Usage: node tools/test.mjs [formants|cpu|rates|fuzz|demos|all]
import { mkdirSync } from "node:fs";
import { Host, loadFmx, writeWav, formants } from "./host.mjs";

const fmx = loadFmx("out/larynx.fmx");
const what = process.argv[2] ?? "all";
const P = Object.fromEntries(fmx.params.map((p) => [p.name, p.id]));
mkdirSync("out/wav", { recursive: true });

const rms = (x, a = 0, b = x.length) => { let s = 0; for (let i = a; i < b; i++) s += x[i] * x[i]; return Math.sqrt(s / Math.max(1, b - a)); };
const peak = (x) => x.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
const db = (x) => (20 * Math.log10(Math.max(1e-9, x))).toFixed(1);

function vowel(v, sr = 48000, extra = {}) {
  const h = new Host(fmx, { sampleRate: sr, state: { seq: v } });
  const set = { [P["Speak Mode"]]: 1, [P["Speak Rate"]]: 0.25, [P.Wobble]: 0, [P.Vibrato]: 0, ...extra };
  const { L } = h.render(1.0, [{ t: 0, set }, { t: 0.01, on: 45, vel: 100 }]);
  return { f: formants(L.subarray(Math.round(0.5 * sr), Math.round(0.9 * sr)), sr), rms: rms(L, sr * 0.5, sr * 0.9) };
}

if (what === "formants" || what === "all") {
  const ref = { a: [730, 1090], A: [660, 1720], e: [530, 1840], E: [500, 1500], i: [270, 2290], I: [390, 1990], o: [450, 900], O: [570, 840], u: [300, 870], U: [440, 1020] };
  console.log("vowel  measured F1/F2/F3            (male reference F1/F2)  level");
  for (const v of Object.keys(ref)) {
    const { f, rms: r } = vowel(v);
    console.log(`  ${v}    ${f.slice(0, 4).map((x) => String(x).padStart(5)).join(" ")}     (${ref[v].join("/")})   ${db(r)} dB`);
  }
}

if (what === "rates" || what === "all") {
  console.log("sample-rate independence, vowel 'a' formants:");
  for (const sr of [22050, 32000, 44100, 48000, 96000, 192000]) {
    const { f, rms: r } = vowel("a", sr);
    console.log(`  ${String(sr).padStart(6)} Hz: ${f.slice(0, 4).join(" ")}  ${db(r)} dB`);
  }
}

if (what === "cpu" || what === "all") {
  for (const [label, choir, notes] of [["1 voice", 1, [57]], ["8 voices (poly)", 1, [45, 52, 57, 60, 64, 67, 69, 72]], ["2 notes x choir 4", 4, [52, 59]]]) {
    const h = new Host(fmx);
    const ev = [{ t: 0, set: { [P.Choir]: choir } }, ...notes.map((k) => ({ t: 0.01, on: k }))];
    const r = h.render(10, ev, { blockSize: 128 });
    console.log(`cpu ${label.padEnd(18)}: ${r.realtimeFactor.toFixed(1)}x realtime, peak ${db(peak(r.L))} dBFS, init ${h.initMs.toFixed(2)} ms`);
  }
  // Denormals: silent blocks deep in a release tail should cost what silence cost before the note.
  const h = new Host(fmx);
  const blocks = (sec) => { for (let i = 0, n = Math.round(sec * h.sr / 128); i < n; i++) h.block(128); };
  const silent = () => { const t0 = performance.now(); blocks(1); return ((performance.now() - t0) * 1000 / Math.round(h.sr / 128)).toFixed(1); };
  blocks(1);
  const times = [`before ${silent()}`];
  h.set(P.Release, 5000);
  h.writeParams();
  h.ex.noteOn(57, 100);
  blocks(0.5);
  h.ex.noteOff(57);
  let t = 0.5;
  for (const at of [10, 30, 90]) { blocks(at - t - 1); times.push(`${at} s ${silent()}`); t = at; }
  console.log(`cpu silent tail       : us per 128-frame block: ${times.join(", ")}`);
}

if (what === "fuzz" || what === "all") {
  let seed = 7;
  const rnd = () => ((seed = (seed * 16807) % 2147483647) / 2147483647);
  let maxPeak = 0;
  for (const sr of [44100, 48000, 96000]) {
    const h = new Host(fmx, { sampleRate: sr, state: { seq: "sha ba di ng kxa  - lo" } });
    const ev = [];
    for (let t = 0; t < 20; t += 0.05) {
      const set = {};
      for (let k = 0; k < 4; k++) {
        const p = fmx.params[Math.floor(rnd() * fmx.params.length)];
        set[p.id] = p.min + rnd() * (p.max - p.min);
      }
      ev.push({ t, set });
      if (rnd() < 0.3) ev.push({ t, on: Math.floor(rnd() * 128), vel: 1 + Math.floor(rnd() * 127) });
      if (rnd() < 0.3) ev.push({ t, off: Math.floor(rnd() * 128) });
      if (rnd() < 0.02) ev.push({ t, reset: true });
      if (rnd() < 0.05) ev.push({ t, play: rnd() < 0.5 });
      if (rnd() < 0.03) ev.push({ t, state: rnd() < 0.2 ? {} : { seq: "a e iou mn" } });
    }
    const r = h.render(20, ev, { input: (i) => Math.sin(i * 0.05) * 0.5 });
    maxPeak = Math.max(maxPeak, peak(r.L), peak(r.R));
  }
  console.log(`fuzz: 60 s of random automation, notes, resets and state changes at 3 rates -> all finite, peak ${maxPeak.toFixed(3)}`);
}

if (what === "demos" || what === "all") {
  const sr = 48000;
  const save = (name, r) => { writeWav(`out/wav/${name}.wav`, r.L, r.R, sr); console.log(`  out/wav/${name}.wav  peak ${db(peak(r.L))} dBFS`); };
  console.log("demos:");

  // 1. Pink Trombone default: drone with slow tongue sweep.
  {
    const h = new Host(fmx);
    const ev = [{ t: 0, on: 50 }];
    for (let t = 0; t < 6; t += 0.02) ev.push({ t, set: { [P["Tongue Position"]]: 0.5 + 0.5 * Math.sin(t * 1.3), [P["Tongue Height"]]: 0.5 + 0.4 * Math.sin(t * 0.7) } });
    ev.push({ t: 6, off: 50 });
    save("01-tongue-sweep", h.render(6.6, ev));
  }
  // 2. Lyrics in Note mode: "ha le lu ya".
  {
    const h = new Host(fmx, { state: { seq: "ha le lu ya ha le lu ya" } });
    const mel = [[57, 0.5], [59, 0.5], [60, 0.75], [57, 1.2], [55, 0.5], [57, 0.5], [59, 0.75], [52, 1.6]];
    const ev = [{ t: 0, set: { [P["Speak Mode"]]: 3, [P["Voice Mode"]]: 2, [P.Glide]: 80, [P.Vibrato]: 25 } }];
    let t = 0.05;
    for (const [k, d] of mel) { ev.push({ t, on: k }); ev.push({ t: t + d * 0.92, off: k }); t += d; }
    save("02-hallelujah", h.render(t + 0.6, ev));
  }
  // 3. Choir chord.
  {
    const h = new Host(fmx);
    const set = { [P.Choir]: 4, [P.Detune]: 16, [P.Spread]: 0.9, [P.Attack]: 400, [P.Release]: 1500, [P.Breath]: 0.45, [P.Tenseness]: 0.55, [P["Tongue Position"]]: 0.25, [P["Tongue Height"]]: 0.55, [P.Lips]: 0.35 };
    const ev = [{ t: 0, set }, { t: 0.01, on: 48 }, { t: 0.01, on: 55 }, { t: 3, off: 48 }, { t: 3, off: 55 }, { t: 3.05, on: 53 }, { t: 3.05, on: 57 }, { t: 6, off: 53 }, { t: 6, off: 57 }];
    save("03-choir", h.render(8, ev));
  }
  // 4. Tempo-synced speech with the transport running.
  {
    const h = new Host(fmx, { state: { seq: "ro bo t ta lk ing ma shi n" } });
    const set = { [P["Speak Mode"]]: 2, [P["Speak Division"]]: 3, [P.Tenseness]: 0.85, [P.Wobble]: 0, [P.Vibrato]: 0, [P.Articulation]: 35, [P["Voice Mode"]]: 1 };
    save("04-robot-sync", h.render(5, [{ t: 0, set, play: true }, { t: 0.01, on: 45 }, { t: 4.6, off: 45 }]));
  }
  // 5. Onset consonants.
  {
    const h = new Host(fmx);
    const ev = [];
    ["B", "D", "G", "M", "N", "Breath"].forEach((_, i) => {
      ev.push({ t: i * 0.6, set: { [P.Onset]: i + 1 } }, { t: i * 0.6 + 0.01, on: 52 }, { t: i * 0.6 + 0.45, off: 52 });
    });
    save("05-onsets", h.render(4, ev));
  }
  // 6. Whisper.
  {
    const h = new Host(fmx, { state: { seq: "shi ha so fa" } });
    const set = { [P.Tenseness]: 0, [P.Breath]: 1, [P["Speak Mode"]]: 1, [P["Speak Rate"]]: 2.5, [P.Fricative]: 0.8 };
    save("06-whisper", h.render(3.5, [{ t: 0, set }, { t: 0.01, on: 57 }, { t: 3.2, off: 57 }]));
  }
  // 7. Talkbox: sawtooth on the main input, tract shaped by the sequencer.
  {
    const h = new Host(fmx, { state: { seq: "wa ya wo yi" } });
    const set = { [P["Input Excite"]]: 0.7, [P.Tenseness]: 0, [P.Breath]: 0, [P["Speak Mode"]]: 1, [P["Speak Rate"]]: 2 };
    const saw = (i) => 0.5 * (((i * 110) / sr) % 1) - 0.25;
    save("07-talkbox", h.render(4, [{ t: 0, set }, { t: 0.01, on: 60 }, { t: 3.8, off: 60 }], { input: saw }));
  }
  // 8. Giant and tiny.
  {
    const h = new Host(fmx);
    const ev = [{ t: 0, set: { [P["Tract Size"]]: 1.4, [P.Transpose]: -12 } }, { t: 0.01, on: 52 }, { t: 1.8, off: 52 },
      { t: 2, set: { [P["Tract Size"]]: 0.7, [P.Transpose]: 12, [P.Wobble]: 0.9, [P.Vibrato]: 50, [P["Vibrato Rate"]]: 9 } }, { t: 2.01, on: 60 }, { t: 3.8, off: 60 }];
    save("08-giant-tiny", h.render(4.3, ev));
  }
}
