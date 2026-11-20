// Checks a .fmx file against the NXS author's contract (fmx-author-contract.md).
// Usage: node tools/validate.mjs out/larynx.fmx
import { readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";
import { parseWasm, scanBody } from "./wasm.mjs";

const MiB = 1024 * 1024;
const errors = [];
const warnings = [];
const err = (m) => errors.push(m);
const warn = (m) => warnings.push(m);

function jsonDepth(v, d = 1) {
  if (v && typeof v === "object") {
    let max = d;
    for (const k of Object.keys(v)) max = Math.max(max, jsonDepth(v[k], d + 1));
    return max;
  }
  return d;
}

// JSON.parse silently keeps the last duplicate key, so scan the text for duplicates.
function checkDuplicateKeys(text, where) {
  let i = 0;
  const stack = [];
  const ws = () => { while (i < text.length && " \t\r\n".includes(text[i])) i++; };
  const str = () => {
    let s = "";
    i++;
    while (text[i] !== '"') { if (text[i] === "\\") { s += text[i] + text[i + 1]; i += 2; } else s += text[i++]; }
    i++;
    return s;
  };
  while (i < text.length) {
    ws();
    const c = text[i];
    if (c === "{") { stack.push({ obj: true, keys: new Set(), expectKey: true }); i++; }
    else if (c === "[") { stack.push({ obj: false }); i++; }
    else if (c === "}" || c === "]") { stack.pop(); i++; }
    else if (c === ",") { const top = stack[stack.length - 1]; if (top?.obj) top.expectKey = true; i++; }
    else if (c === ":") i++;
    else if (c === '"') {
      const top = stack[stack.length - 1];
      const s = str();
      if (top?.obj && top.expectKey) {
        if (top.keys.has(s)) err(`${where}: duplicate key "${s}"`);
        top.keys.add(s);
        top.expectKey = false;
      }
    } else i++;
  }
}

function decodePayload(field, s) {
  if (typeof s !== "string") { err(`${field} must be a string`); return null; }
  if (!s.startsWith("H4sI")) err(`${field} must start with H4sI (gzip+base64)`);
  if (!/^[A-Za-z0-9+/]*={0,2}$/.test(s)) err(`${field} is not single-line standard base64`);
  const gz = Buffer.from(s, "base64");
  if (gz[0] !== 0x1f || gz[1] !== 0x8b) { err(`${field}: not gzip`); return null; }
  const raw = gunzipSync(gz);
  if (raw.length > 10 * MiB) err(`${field} inflates to ${raw.length} bytes (> 10 MiB)`);
  return raw;
}

const CURVES = new Set(["linear", "squared", "cubed", "sqrt", "cbrt", "exponential"]);

function checkParams(meta) {
  const params = meta?.params;
  if (!Array.isArray(params)) { err("metadata.params must be an array"); return []; }
  if (params.length > 1024) err("more than 1024 params");
  const ids = new Set();
  for (const [i, p] of params.entries()) {
    const at = `param[${i}]`;
    if (!Number.isInteger(p.id) || p.id < 0 || p.id > 1023) err(`${at}: bad id`);
    if (ids.has(p.id)) err(`${at}: duplicate id ${p.id}`);
    ids.add(p.id);
    if (typeof p.name !== "string" || !p.name.trim() || p.name.length > 64) err(`${at}: bad name`);
    for (const k of ["min", "max", "default", "step"]) if (typeof p[k] !== "number" || !Number.isFinite(p[k])) err(`${at}: ${k} must be finite`);
    if (!(p.min <= p.max)) err(`${at}: min > max`);
    if (!(p.default >= p.min && p.default <= p.max)) err(`${at}: default outside range`);
    if (!CURVES.has(p.curve)) err(`${at}: bad curve ${p.curve}`);
    if (p.curve === "exponential" && !(p.min > 0)) err(`${at}: exponential needs min > 0`);
    for (const k of ["stepped", "automatable"]) if (k in p && typeof p[k] !== "boolean") err(`${at}: ${k} must be boolean`);
    if ("choices" in p) {
      if (!Array.isArray(p.choices) || p.choices.some((c) => typeof c !== "string")) err(`${at}: choices must be strings`);
      else if (p.choices.length) {
        if (p.choices.length > 1024) err(`${at}: too many choices`);
        const want = (p.max - p.min) / p.step + 1;
        if (Math.abs(want - p.choices.length) > 1e-9) err(`${at}: ${p.choices.length} choices, expected ${want}`);
        if (p.step !== 1) warn(`${at}: choices with step != 1 are mislabelled by Studio`);
      }
    }
    const stepped = p.stepped || (p.choices && p.choices.length > 0);
    if (stepped && !(p.step > 0)) err(`${at}: stepped needs step > 0`);
  }
  return params;
}

const SIG = (t) => `${t.params.map(vt).join(",")}->${t.results.map(vt).join(",")}`;
function vt(b) { return { 0x7f: "i32", 0x7e: "i64", 0x7d: "f32", 0x7c: "f64", 0x7b: "v128", 0x70: "funcref", 0x6f: "externref" }[b] ?? `?${b}`; }

const IMPORTS = {
  abort: "i32,i32,i32,i32->",
  hostExposeBuffer: "i32,i32,i32,i32->i32",
  getStateString: "i32,i32,i32,i32->i32",
  getStateInt: "i32,i32,i32->i32",
};
const EXPORTS = {
  init: ["f32->"], process: ["i32,i32,i32,i32,i32->"], getAbiVersion: ["->i32"], getNumParams: ["->i32"],
  reset: ["->"], noteOn: ["i32,i32->"], noteOff: ["i32->", "i32,i32->"], __setArgumentsLength: ["i32->"], onStateChanged: ["->"],
};
const REQUIRED = ["init", "process", "getAbiVersion", "getNumParams"];
const REJECTED = ["pitchBend", "controlChange", "channelPressure"];
const ALLOWED_FEATURES = new Set(["bulk-memory", "bulk-memory-opt", "call-indirect-overlong", "multivalue", "mutable-globals", "nontrapping-fptoint", "reference-types", "sign-ext", "simd128"]);
const HOST_RANGES = [[65536, 65791], [66048, 66107], [69632, 73471], [98304, 131075]];

function checkWasm(bytes, params) {
  const m = parseWasm(bytes);
  const nImportedFuncs = m.imports.filter((i) => i.kind === 0).length;
  const funcType = (idx) => m.types[idx < nImportedFuncs ? m.imports.filter((i) => i.kind === 0)[idx].type : m.funcs[idx - nImportedFuncs]];

  for (const imp of m.imports) {
    if (imp.kind !== 0) { err(`import ${imp.module}.${imp.name}: only function imports allowed`); continue; }
    const want = imp.module === "env" ? IMPORTS[imp.name] : undefined;
    if (!want) err(`import ${imp.module}.${imp.name} not allowed`);
    else if (SIG(m.types[imp.type]) !== want) err(`import ${imp.name}: signature ${SIG(m.types[imp.type])}, want ${want}`);
  }

  if (m.memories.length !== 1 || m.imports.some((i) => i.kind === 2)) err("need exactly one defined memory");
  const mem = m.memories[0];
  if (mem) {
    if (mem.shared) err("memory must not be shared");
    if (mem.mem64) err("memory64 not allowed");
    if (mem.min < 2 || mem.min > 1024) err(`initial memory ${mem.min} pages outside 2..1024`);
  }
  const exp = new Map(m.exports.map((e) => [e.name, e]));
  if (exp.get("memory")?.kind !== 2) err("memory must be exported as 'memory'");
  for (const r of REQUIRED) if (!exp.has(r)) err(`missing export ${r}`);
  for (const r of REJECTED) if (exp.has(r)) err(`export ${r} is rejected`);
  if (exp.has("noteOn") !== exp.has("noteOff")) err("noteOn and noteOff must be exported together");
  for (const [nm, sigs] of Object.entries(EXPORTS)) {
    const e = exp.get(nm);
    if (!e) continue;
    if (e.kind !== 0) { err(`export ${nm} must be a function`); continue; }
    const s = SIG(funcType(e.index));
    if (!sigs.includes(s)) err(`export ${nm}: signature ${s}, want ${sigs.join(" or ")}`);
  }
  const body = (nm) => { const e = exp.get(nm); return e ? m.bodies[e.index - nImportedFuncs] : null; };
  const abi = body("getAbiVersion");
  if (abi && Buffer.compare(Buffer.from(abi), Buffer.from([0x00, 0x41, 0x01, 0x0b])) !== 0) err(`getAbiVersion body is ${Buffer.from(abi).toString("hex")}, want 0041010b`);
  const np = body("getNumParams");
  let numParams = null;
  if (np) {
    const b = Buffer.from(np);
    if (b[0] !== 0x00 || b[1] !== 0x41 || b[b.length - 1] !== 0x0b) err(`getNumParams body ${b.toString("hex")} isn't i32.const N`);
    else {
      let v = 0, s = 0, i = 2, x;
      do { x = b[i++]; v |= (x & 0x7f) << s; s += 7; } while (x & 0x80);
      if (s < 32 && x & 0x40) v |= -1 << s;
      if (i !== b.length - 1) err("getNumParams body has extra instructions");
      numParams = v;
      const maxId = Math.max(-1, ...params.map((p) => p.id));
      if (!(v <= 1024 && v > maxId)) err(`getNumParams = ${v}, must be > largest id ${maxId} and <= 1024`);
    }
  }

  const nFuncs = nImportedFuncs + m.funcs.length;
  if (nFuncs > 20000) err("too many functions");
  if (m.codeSectionSize > 4 * MiB) err("code section > 4 MiB");
  if (m.globals.length > 1000) err("too many globals");
  if (m.data.length + m.elemCount > 10000) err("too many data/element segments");
  if (m.tables.length > 1) err("more than one table");
  if (m.tables[0] && m.tables[0].limits.min > 10000) err("table too large");

  const types = m.funcs.map((t) => m.types[t]);
  const allIssues = new Set();
  m.bodies.forEach((b, i) => {
    if (b.length > 512 * 1024) err(`function ${i} body > 512 KiB`);
    const { locals, issues } = scanBody(b);
    if (locals + types[i].params.length > 50000) err(`function ${i}: too many locals`);
    issues.forEach((x) => allIssues.add(x));
  });
  for (const x of allIssues) err(`instruction outside Wasm 2.0: ${x}`);
  for (const f of m.targetFeatures ?? []) if (f.prefix !== "-" && !ALLOWED_FEATURES.has(f.name)) err(`target feature ${f.name} not allowed`);

  const initBytes = mem ? mem.min * 65536 : 0;
  for (const [i, d] of m.data.entries()) {
    if (!d.active) continue;
    if (!d.offset.simple) { err(`data segment ${i}: offset isn't i32.const`); continue; }
    const lo = d.offset.value >>> 0, hi = lo + d.len - 1;
    if (hi >= initBytes) err(`data segment ${i} outside initial memory`);
    for (const [a, b] of HOST_RANGES) if (d.len > 0 && lo <= b && hi >= a) err(`data segment ${i} [${lo}, ${hi}] overlaps host range [${a}, ${b}]`);
  }

  let spIdx = null;
  const spExp = exp.get("__stack_pointer");
  if (spExp && spExp.kind === 3) spIdx = spExp.index;
  else for (const [idx, nm] of m.globalNames) if (nm === "__stack_pointer") spIdx = idx;
  let sp = null;
  if (spIdx === null) warn("no __stack_pointer found; upload skips the stack check");
  else {
    const g = m.globals[spIdx];
    if (!g?.init.simple) err("__stack_pointer init isn't a single i32.const");
    else if (g.init.value > 65536) err(`__stack_pointer starts at ${g.init.value} (> 65536)`);
    else sp = g.init.value;
  }

  return {
    numParams,
    memoryPages: mem?.min,
    sidechain: initBytes >= 131076,
    stackPointer: sp,
    imports: m.imports.map((i) => i.name),
    exports: m.exports.map((e) => e.name),
    features: (m.targetFeatures ?? []).map((f) => f.prefix + f.name),
    functions: nFuncs,
    nameSection: m.customs.some((c) => c.name === "name"),
    dataSegments: m.data.map((d) => `${d.offset?.value}+${d.len}`),
  };
}

export function validate(path) {
  const buf = readFileSync(path);
  if (buf.length > 5 * MiB) err(`file is ${buf.length} bytes (> 5 MiB)`);
  if (buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf) err("file has a BOM");
  const text = new TextDecoder("utf-8", { fatal: true }).decode(buf);
  checkDuplicateKeys(text, "file");
  const doc = JSON.parse(text);
  if (!doc || typeof doc !== "object" || Array.isArray(doc)) throw new Error("top level must be an object");
  if (jsonDepth(doc) > 32) err("nesting depth > 32");
  if (typeof doc.name !== "string" || !doc.name.trim() || doc.name.length > 255) err("bad name");
  if (doc.type !== "vst_effect" && doc.type !== "vst_instrument") err("bad type");
  if ("version" in doc && (typeof doc.version !== "string" || doc.version.length > 100)) err("bad version");
  let meta = doc.metadata;
  if (typeof meta === "string") { checkDuplicateKeys(meta, "metadata"); meta = JSON.parse(meta); }
  if (!meta || typeof meta !== "object") err("metadata must be an object or JSON string");
  if (jsonDepth(meta) > 32) err("metadata nesting depth > 32");
  const params = checkParams(meta);
  const html = decodePayload("html", doc.html);
  const wasm = decodePayload("wasm", doc.wasm);
  let info = null;
  if (wasm) {
    info = checkWasm(wasm, params);
    if (doc.type === "vst_instrument" && !(info.exports.includes("noteOn") && info.exports.includes("noteOff"))) err("vst_instrument must export noteOn and noteOff");
  }
  if (html) {
    const s = html.toString("utf8");
    if (/<(script|link|img|iframe|object|embed)[^>]+(src|href)\s*=\s*["']?(https?:|\/\/)/i.test(s)) err("html references external URLs");
    if (/<base\b/i.test(s)) err("html uses <base>");
  }
  return { errors, warnings, info, params: params.length, htmlBytes: html?.length, wasmBytes: wasm?.length, fileBytes: buf.length };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const r = validate(process.argv[2] ?? "out/larynx.fmx");
  console.log(JSON.stringify({ ...r.info, params: r.params, fileBytes: r.fileBytes, htmlBytes: r.htmlBytes, wasmBytes: r.wasmBytes }, null, 2));
  for (const w of r.warnings) console.log("WARN ", w);
  for (const e of r.errors) console.log("ERROR", e);
  console.log(r.errors.length ? `INVALID (${r.errors.length} errors)` : "VALID");
  process.exit(r.errors.length ? 1 : 0);
}
