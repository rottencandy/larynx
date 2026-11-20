// Minimal WebAssembly binary parser used by the .fmx validator.

export function parseWasm(bytes) {
  const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let p = 0;
  const fail = (m) => { throw new Error(`wasm parse @${p}: ${m}`); };
  const byte = () => (p < u8.length ? u8[p++] : fail("eof"));
  const u32 = () => {
    let r = 0, shift = 0, b;
    do { b = byte(); r |= (b & 0x7f) << shift; shift += 7; } while (b & 0x80 && shift < 35);
    return r >>> 0;
  };
  const sleb = (bits) => {
    let r = 0n, shift = 0n, b;
    do { b = byte(); r |= BigInt(b & 0x7f) << shift; shift += 7n; } while (b & 0x80);
    if (shift < BigInt(bits) && (b & 0x40)) r |= -(1n << shift);
    return r;
  };
  const name = () => { const n = u32(); const s = new TextDecoder().decode(u8.subarray(p, p + n)); p += n; return s; };
  const limits = () => {
    const flag = byte();
    const min = u32();
    const max = flag & 1 ? u32() : null;
    return { flag, min, max, shared: !!(flag & 2), mem64: !!(flag & 4) };
  };
  const constExpr = () => {
    const start = p;
    const op = byte();
    let value = null, simple = false;
    if (op === 0x41) { value = Number(sleb(32)); simple = true; }
    else if (op === 0x42) sleb(64);
    else if (op === 0x43) p += 4;
    else if (op === 0x44) p += 8;
    else if (op === 0x23 || op === 0xd2) u32();
    else if (op === 0xd0) byte();
    else if (op === 0xfd) { u32(); p += 16; }
    else fail(`unsupported const expr op 0x${op.toString(16)}`);
    const end = byte();
    if (end !== 0x0b) { simple = false; while (u8[p - 1] !== 0x0b) byte(); }
    return { op, value, simple, raw: u8.slice(start, p) };
  };

  if (u32le(u8, 0) !== 0x6d736100) fail("bad magic");
  if (u32le(u8, 4) !== 1) fail("bad version");
  p = 8;

  const m = {
    types: [], imports: [], funcs: [], tables: [], memories: [], globals: [], exports: [],
    start: null, elemCount: 0, bodies: [], data: [], customs: [], codeSectionSize: 0,
    funcNames: new Map(), globalNames: new Map(), targetFeatures: null,
  };

  while (p < u8.length) {
    const id = byte();
    const size = u32();
    const end = p + size;
    switch (id) {
      case 0: {
        const nm = name();
        const payload = u8.subarray(p, end);
        m.customs.push({ name: nm, size: payload.length });
        if (nm === "name") parseNames(payload, m);
        if (nm === "target_features") m.targetFeatures = parseFeatures(payload);
        break;
      }
      case 1: {
        const n = u32();
        for (let i = 0; i < n; i++) {
          if (byte() !== 0x60) fail("non-func type");
          const params = Array.from({ length: u32() }, () => byte());
          const results = Array.from({ length: u32() }, () => byte());
          m.types.push({ params, results });
        }
        break;
      }
      case 2: {
        const n = u32();
        for (let i = 0; i < n; i++) {
          const mod = name(), field = name(), kind = byte();
          const imp = { module: mod, name: field, kind };
          if (kind === 0) imp.type = u32();
          else if (kind === 1) { byte(); imp.limits = limits(); }
          else if (kind === 2) imp.limits = limits();
          else if (kind === 3) { byte(); byte(); }
          else fail("bad import kind");
          m.imports.push(imp);
        }
        break;
      }
      case 3: { const n = u32(); for (let i = 0; i < n; i++) m.funcs.push(u32()); break; }
      case 4: { const n = u32(); for (let i = 0; i < n; i++) { const rt = byte(); m.tables.push({ rt, limits: limits() }); } break; }
      case 5: { const n = u32(); for (let i = 0; i < n; i++) m.memories.push(limits()); break; }
      case 6: {
        const n = u32();
        for (let i = 0; i < n; i++) { const vt = byte(); const mut = byte(); m.globals.push({ vt, mut, init: constExpr() }); }
        break;
      }
      case 7: { const n = u32(); for (let i = 0; i < n; i++) m.exports.push({ name: name(), kind: byte(), index: u32() }); break; }
      case 8: m.start = u32(); break;
      case 9: m.elemCount = u32(); p = end; break;
      case 10: {
        m.codeSectionSize = size;
        const n = u32();
        for (let i = 0; i < n; i++) {
          const bsize = u32();
          const bstart = p;
          m.bodies.push(u8.subarray(bstart, bstart + bsize));
          p = bstart + bsize;
        }
        break;
      }
      case 11: {
        const n = u32();
        for (let i = 0; i < n; i++) {
          const flag = u32();
          let offset = null, active = true, memidx = 0;
          if (flag === 0) offset = constExpr();
          else if (flag === 1) active = false;
          else if (flag === 2) { memidx = u32(); offset = constExpr(); }
          else fail("bad data flag");
          const len = u32();
          p += len;
          m.data.push({ active, memidx, offset, len });
        }
        break;
      }
      case 12: u32(); break;
      default: fail(`unknown section ${id}`);
    }
    p = end;
  }
  return m;
}

function u32le(u8, o) { return (u8[o] | (u8[o + 1] << 8) | (u8[o + 2] << 16) | (u8[o + 3] << 24)) >>> 0; }

function reader(u8) {
  let p = 0;
  const r = {
    get pos() { return p; }, set pos(v) { p = v; },
    eof: () => p >= u8.length,
    byte: () => { if (p >= u8.length) throw new Error("eof"); return u8[p++]; },
    u32: () => { let x = 0, s = 0, b; do { b = r.byte(); x |= (b & 0x7f) << s; s += 7; } while (b & 0x80 && s < 35); return x >>> 0; },
    skipLeb: () => { let b; do { b = r.byte(); } while (b & 0x80); },
    name: () => { const n = r.u32(); const s = new TextDecoder().decode(u8.subarray(p, p + n)); p += n; return s; },
  };
  return r;
}

function parseNames(payload, m) {
  const r = reader(payload);
  while (!r.eof()) {
    const id = r.byte();
    const size = r.u32();
    const end = r.pos + size;
    if (id === 1 || id === 7) {
      const n = r.u32();
      for (let i = 0; i < n; i++) {
        const idx = r.u32();
        const nm = r.name();
        (id === 1 ? m.funcNames : m.globalNames).set(idx, nm);
      }
    }
    r.pos = end;
  }
}

function parseFeatures(payload) {
  const r = reader(payload);
  const n = r.u32();
  const out = [];
  for (let i = 0; i < n; i++) { const prefix = String.fromCharCode(r.byte()); out.push({ prefix, name: r.name() }); }
  return out;
}

// Walks every instruction of a function body and reports anything outside
// WebAssembly 2.0 (threads, tail calls, exceptions, GC, relaxed SIMD, ...).
export function scanBody(body) {
  const r = reader(body);
  const issues = [];
  let locals = 0;
  const nl = r.u32();
  for (let i = 0; i < nl; i++) { locals += r.u32(); r.byte(); }
  const blocktype = () => {
    const b = body[r.pos];
    if (b === 0x40 || b === 0x7f || b === 0x7e || b === 0x7d || b === 0x7c || b === 0x7b || b === 0x70 || b === 0x6f) { r.pos++; return; }
    r.skipLeb();
  };
  const memarg = () => { const align = r.u32(); if (align & 0x40) { issues.push("multi-memory memarg"); r.u32(); } r.u32(); };
  while (!r.eof()) {
    const op = r.byte();
    if (op === 0x02 || op === 0x03 || op === 0x04) blocktype();
    else if (op <= 0x01 || op === 0x05 || op === 0x0b || op === 0x0f || op === 0x1a || op === 0x1b || op === 0xd1) { /* no immediates */ }
    else if (op === 0x0c || op === 0x0d || op === 0x10 || (op >= 0x20 && op <= 0x26) || op === 0xd2) r.u32();
    else if (op === 0x0e) { const n = r.u32(); for (let i = 0; i <= n; i++) r.u32(); }
    else if (op === 0x11) { r.u32(); r.u32(); }
    else if (op === 0x1c) { const n = r.u32(); for (let i = 0; i < n; i++) r.byte(); }
    else if (op >= 0x28 && op <= 0x3e) memarg();
    else if (op === 0x3f || op === 0x40) { const b = r.u32(); if (b !== 0) issues.push("multi-memory memory.size/grow"); }
    else if (op === 0x41 || op === 0x42) r.skipLeb();
    else if (op === 0x43) r.pos += 4;
    else if (op === 0x44) r.pos += 8;
    else if (op >= 0x45 && op <= 0xc4) { /* numeric, incl. sign-extension */ }
    else if (op === 0xd0) r.byte();
    else if (op === 0xfc) {
      const sub = r.u32();
      if (sub <= 7) { /* sat trunc */ }
      else if (sub === 8) { r.u32(); r.byte(); }
      else if (sub === 9 || sub === 13 || sub === 15 || sub === 16 || sub === 17) r.u32();
      else if (sub === 10) { r.byte(); r.byte(); }
      else if (sub === 11) r.byte();
      else if (sub === 12 || sub === 14) { r.u32(); r.u32(); }
      else { issues.push(`0xfc ${sub} (beyond 2.0)`); break; }
    } else if (op === 0xfd) {
      const sub = r.u32();
      if (sub <= 11 || sub === 92 || sub === 93) memarg();
      else if (sub === 12 || sub === 13) r.pos += 16;
      else if (sub >= 21 && sub <= 34) r.byte();
      else if (sub >= 84 && sub <= 91) { memarg(); r.byte(); }
      else if (sub >= 0x100) { issues.push(`relaxed SIMD 0xfd ${sub}`); break; }
    } else {
      const names = { 0x06: "try", 0x07: "catch", 0x08: "throw", 0x09: "rethrow", 0x0a: "throw_ref", 0x12: "return_call", 0x13: "return_call_indirect", 0x14: "call_ref", 0x15: "return_call_ref", 0x18: "delegate", 0x19: "catch_all", 0x1f: "try_table", 0xd3: "ref.eq", 0xd4: "ref.as_non_null", 0xd5: "br_on_null", 0xd6: "br_on_non_null", 0xfb: "GC prefix", 0xfe: "atomics prefix" };
      issues.push(`opcode 0x${op.toString(16)} ${names[op] ?? "(unknown)"}`);
      break;
    }
  }
  return { locals, issues };
}
