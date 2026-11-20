// Builds out/larynx.fmx from dsp/ (Rust -> wasm), ui/index.html and params.json.
import { execSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { gzipSync } from "node:zlib";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

execSync("cargo build --release", { cwd: join(root, "dsp"), stdio: "inherit" });
const wasm = readFileSync(join(root, "dsp/target/wasm32-unknown-unknown/release/larynx.wasm"));

const params = JSON.parse(readFileSync(join(root, "params.json"), "utf8")).map((p) => ({
  id: p.id,
  name: p.name,
  type: p.type ?? "float",
  automatable: p.automatable ?? true,
  meta: false,
  min: p.min,
  max: p.max,
  default: p.default,
  step: p.step ?? 0.001,
  label: p.label ?? "",
  unit: p.unit ?? "none",
  curve: p.curve ?? "linear",
  stepped: p.stepped ?? false,
  choices: p.choices ?? [],
}));

const template = readFileSync(join(root, "ui/index.html"), "utf8");
const marker = "/*__PARAMS__*/null";
if (!template.includes(marker)) throw new Error("ui/index.html is missing the params marker");
const html = template.replace(marker, () => JSON.stringify(params));

const pack = (buf) => gzipSync(buf, { level: 9 }).toString("base64");
const fmx = {
  name: "Larynx",
  type: "vst_instrument",
  version: "1.0.0",
  html: pack(Buffer.from(html, "utf8")),
  wasm: pack(wasm),
  metadata: JSON.stringify({ params }),
};

mkdirSync(join(root, "out"), { recursive: true });
const outPath = join(root, "out/larynx.fmx");
writeFileSync(outPath, JSON.stringify(fmx));
console.log(`wrote ${outPath}: ${(JSON.stringify(fmx).length / 1024).toFixed(1)} KiB (wasm ${wasm.length} B, html ${html.length} B)`);

const hostJs = readFileSync(join(root, "tools/preview-host.js"), "utf8")
  .replace("__PREVIEW_PARAMS__", () => JSON.stringify(params))
  .replace("__PREVIEW_WASM__", () => wasm.toString("base64"));
const preview = html.replace("<head>", () => `<head><script>${hostJs}</script>`);
writeFileSync(join(root, "out/preview.html"), preview);
console.log(`wrote ${join(root, "out/preview.html")} (browser preview: play with A-K keys)`);
