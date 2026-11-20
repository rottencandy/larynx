> Note: This text was written by Opus 5.5

# Creating an NXS plugin: .fmx author's contract

Nov 13, 2026 · @Silas Gyger

This is what your `.fmx` plugin must do to be valid and run in Audiotool, and what the host guarantees in return.

**NXS and .fmx.** In Audiotool, a plugin device is called NXS. `.fmx` is the file format an NXS plugin is shipped in. "Create an NXS plugin" and "create an .fmx plugin" ask for the same thing: one `.fmx` file that follows this contract.

**What a plugin is.** An `.fmx` plugin is a single JSON file that bundles three things: a WebAssembly module that processes audio (the DSP), an HTML page that serves as its interface (the UI), and a list of parameters. Audiotool loads it into a device with a main audio input, a sidechain input, a note input and an audio output. The same plugin runs in Studio, in Booster and in the server renderer, in real time and offline.

**What this document is.** The complete set of rules a valid plugin must follow, and what the host guarantees in return. Every limit, memory address, call and message is listed here. You can pass it to an agent to check the shape of your plugin against the standard.

**What it isn't.** A tutorial or getting-started guide. To learn how a plugin is built, read [the implementation guide](https://audiotool.com/blog) instead.

**When a file is valid.** A file is valid only once upload accepts it. Hosts don't re-check upload rules, and loading a local file in Studio's dev mode skips upload validation, so a file that plays locally may still be rejected on upload. The upload validator isn't available as a public tool yet.

**Wording.** "Must" and "must not" are hard rules. "Should" is a strong recommendation that a plugin or host may in rare cases deviate from.

## 1. Plugin requirements

A valid .fmx plugin meets every requirement below. Files that don't are rejected on upload.

Not every rule can be checked on upload. Some, such as never writing to host-owned memory at runtime (§3) or staying under the memory cap (§2), only show up while the plugin runs: breaking them passes upload but faults the device or stops it from loading (§4).

### File and manifest

The file is a single UTF-8 JSON object, without a byte-order mark, of at most **5 MiB** and nesting depth ≤ 32. Keys must be unique at every level, including inside the `metadata` string.

| Key | Type | Required | Content |
| --- | --- | --- | --- |
| `name` | string | yes | Display name, 1–255 characters, not only whitespace. |
| `type` | string | yes | `vst_effect` or `vst_instrument`. Only sets how the plugin is labelled (e.g. in the preset browser). A `vst_instrument` must export `noteOn` and `noteOff`. |
| `html` | string | yes | The UI document, encoded as below. Inflates to at most **10 MiB**. |
| `wasm` | string | yes | The DSP module, encoded as below. Inflates to at most **10 MiB**. |
| `metadata` | string or object | yes | `{ "params": [ … ] }`, normally serialized as a JSON string. |
| `version` | string | no | Optional and ignored by hosts. When present, a string of at most 100 characters; any other value is rejected. No format rule. |
| `versionId`, `spaceId`, `spaceVersion`, `signature`, any other key | any | no | Optional and ignored: any value, or none, is accepted. Don't rely on them. |

**Encoding `html` and `wasm`:**

1. Take the raw bytes: the HTML document as UTF-8 text, or the wasm binary.
2. Compress them with gzip (RFC 1952, magic bytes `1f 8b`). Raw deflate or zlib streams are not accepted.
3. Encode the result as standard base64 (RFC 4648 alphabet `A–Z a–z 0–9 + /`, with `=` padding), on one line, with no `data:` prefix.

Both strings therefore start with `H4sI`.

**One file is one plugin.** A device never switches to another file or version; users add a new device to use a new version.

A minimal file, with the base64 payloads and the `metadata` string shortened:

```json
{
  "name": "Simple Gain",
  "type": "vst_effect",
  "html": "H4sIAAAAAAAAA+y9e3vb…",
  "wasm": "H4sIAAAAAAAAA+17d3gT…",
  "metadata": "{\"params\":[{\"id\":0,\"name\":\"Gain\",…}]}"
}
```

The `metadata` string decodes to:

```json
{
  "params": [
    { "id": 0, "name": "Gain", "type": "gain", "automatable": true, "meta": false,
      "min": -60, "max": 12, "default": 0, "step": 0.1,
      "label": "dB", "unit": "db", "curve": "linear", "stepped": false, "choices": [] },
    { "id": 1, "name": "Mode", "type": "int", "automatable": true, "meta": false,
      "min": 0, "max": 2, "default": 0, "step": 1,
      "label": "", "unit": "none", "curve": "linear", "stepped": true, "choices": ["Soft", "Hard", "Fold"] }
  ]
}
```

### Parameters (`metadata.params[]`)

Every param must have `id` (integer), `name` (string), `min`, `max`, `default` and `step` (finite numbers) and `curve` (string). `stepped` and `automatable` are optional booleans and `choices` is an optional array of strings; if present with another type, the file is rejected. Missing optional fields mean `stepped` false, `choices` empty and `automatable` true. An integer is any integral JSON number: `2` and `2.0` both mean id 2.

| Field | Requirement |
| --- | --- |
| `id` | Unique integer in 0–1023; at most 1024 params. Ids only need to be stable within one file. |
| `name` | Non-empty and not only whitespace, at most 64 characters. |
| `min`, `max`, `default`, `step` | Plain values, in the units your DSP reads (§3). Finite; `min ≤ max`; `default` in \[min, max\], bounds included. `default` doesn't have to lie on a step. |
| `curve` | One of `linear`, `squared`, `cubed`, `sqrt`, `cbrt`, `exponential`. `exponential` needs `min > 0`. |
| `stepped` | Needs `step > 0`. Non-empty `choices` makes a param stepped. On a non-stepped param, step is only a UI hint; values are never snapped to it. |
| `choices` | At most 1024 strings. Either empty (`[]`) or exactly `(max − min)/step + 1` of them. Choice `i` is the value `min + i·step`. |
| `automatable` | Defaults to true. Non-automatable params are hidden from automation but otherwise behave normally. |
| `unit`, `label` | Display only. |
| `type`, `meta`, any other key | Ignored. Flow emits `type` (`float`, `int`, `percent`, `gain`, …) and `meta: false`; both may be omitted. |

**Defaults.** `default` is the value a new device starts with: when Studio creates a device from your file, it stores your default, normalized as below. Nothing uses it after that. Studio's Reset in a parameter's context menu currently sets the param to normalized 0 (its `min`), not to `default`, and no host ever resets params for you. If your UI offers a reset, such as a double-click, send the normalized default with `SPVFUI` (§6). A stepped default that isn't on a step reaches your DSP snapped, like any other value.

**Plain and normalized values.** Hosts store each param as a normalized value n in \[0, 1\]. Your DSP reads plain values v (§3), and your UI sends and receives normalized ones (§6). With k = 1, 2, 3, 1/2, 1/3 for `linear`, `squared`, `cubed`, `sqrt`, `cbrt`:

| Curve | Normalized → plain | Plain → normalized |
| --- | --- | --- |
| `linear`, `squared`, `cubed`, `sqrt`, `cbrt` | v = min + n^k·(max − min) | n = ((v − min)/(max − min))^(1/k) |
| `exponential` | v = exp(ln(min) + n·ln(max/min)) | n = ln(v/min) / ln(max/min) |

- **Stepped params** are snapped on the plain value, after the curve: v = min + round((v − min)/step)·step, clamped to \[min, max\]. Your DSP reads the snapped value, and `SPVFD` sends its normalized form. On a non-linear curve, the steps are therefore not evenly spaced in normalized space.
- **Choices:** choice `i` is the plain value `min + i·step`; for a `linear` param that is normalized `i / (count − 1)`. Studio's own parameter strip currently labels and parses choices as `min + i`, which is right only for `step` 1, so use step 1 for choices.

## 2. Wasm module

### Features and limits

- **Allowed:** WebAssembly 2.0 core only: mutable globals, sign-extension, non-trapping float-to-int, bulk memory, reference types, multi-value and fixed-width SIMD. A `start` section is allowed; it runs before `init`.
- **Not allowed:** every feature beyond Wasm 2.0, including threads (atomics and shared memory), tail calls, exception handling, GC and typed function references, relaxed SIMD, memory64, multi-memory and extended constant expressions. Hosts don't filter features, so a local file using them may run in dev mode and still be rejected on upload.
- **Limits:** at most 20 000 functions, a 4 MiB code section, 512 KiB per function body, 50 000 locals per function (parameters included), 1 000 globals, 10 000 data and element segments, and one table of at most 10 000 elements.
- **Memory:** exactly one memory, defined in the module (not imported), not shared, exported as `memory`. Initial size 2–1024 pages (at least 131072 bytes, at most 64 MiB). Any declared maximum, or none, is accepted. Your memory is capped at 64 MiB (1024 pages), or your declared maximum if lower. After `init` returns, the host adds **one page** for its audio buffers on top of that; it doesn't count against your maximum or the cap, and it is not yours. A `memory.grow` past your limit fails; if the plugin then traps or aborts, that is a fault (§4). Staying under the cap is your job: upload can't see how much you allocate at runtime, so a plugin that needs more than 64 MiB, or ends `init` above 1024 pages, passes upload and then fails to load or faults.
- **Data segments:** every active segment must have a constant `i32.const` offset and lie inside the initial memory. Upload rejects any active segment that overlaps a "read" or "reserved" range in §3 (65536–65791, 66048–66107, 69632–73471, 98304–131075). The free range 65792–66047 between params and transport may hold data. Passive segments aren't checked.
- **Stack pointer:** put the shadow stack first: the initial stack pointer at or below 65536, growing down into 0–65535, so it never covers a host range. Put static data above the host ranges (flags in the appendix). Upload checks this best-effort. It finds the stack pointer through the `__stack_pointer` export or, failing that, a name-section entry of that name, and rejects an initial value that isn't a single `i32.const` ≤ 65536. If it finds neither, it skips the check, and stack placement is your responsibility. Modules without a stack are fine.
- **Allocation:** allocate everything you need in `init`. Don't grow memory after `init`: `process` runs on the audio thread, and `memory.grow` there can stall it and cause dropouts. Growing later still works up to the cap, but it is discouraged.

### Imports

Use any subset of these, with exactly these signatures. Anything else, including imported memory, tables or globals, is rejected.

| Import | Signature | Use |
| --- | --- | --- |
| `env.abort(msgPtr, filePtr, line, col)` | `(i32, i32, i32, i32) → ()` | Calling it is a fault (§4). |
| `env.hostExposeBuffer(namePtr, nameLen, ptr, floatCount)` | `(i32, i32, i32, i32) → i32` | Expose a buffer to your UI; call from `init` only (§6). |
| `env.getStateString(keyPtr, keyLen, outPtr, outCap)` | `(i32, i32, i32, i32) → i32` | Read custom state; call from `onStateChanged` only (§5). |
| `env.getStateInt(keyPtr, keyLen, default)` | `(i32, i32, i32) → i32` | Read custom state; call from `onStateChanged` only (§5). |

Audio files aren't supported. Importing any of `env.hostOpenAudioFile`, `env.hostGetAudioFileSampleRate`, `env.hostGetAudioFileChannels`, `env.hostGetAudioFileFrames` or `env.hostReadAudioFileChannel` gets the file rejected.

### Exports

| Export | Signature | Status |
| --- | --- | --- |
| `memory` | memory | Required. |
| `init(sampleRate)` | `(f32) → ()` | Required. Called once per instance. |
| `process(inL, inR, outL, outR, frames)` | `(i32 × 5) → ()` | Required (§4). |
| `getAbiVersion()` | `() → i32` | Required. Body must be exactly `i32.const 1` followed by `end`: no locals, no other instructions (encoded body `00 41 01 0b`). |
| `getNumParams()` | `() → i32` | Required. Body must be exactly `i32.const N` followed by `end`, with no locals and no other instructions. N ≤ 1024 and N > your largest param id. |
| `reset()` | `() → ()` | Optional (§4). |
| `noteOn(key, velocity)` | `(i32, i32) → ()` | Optional; export together with `noteOff` or not at all. |
| `noteOff(key)` or `noteOff(key, velocity)` | `(i32) → ()` or `(i32, i32) → ()` | Optional; either form works. |
| `__setArgumentsLength(n)` | `(i32) → ()` | Optional. If exported, called with 2 before every two-argument `noteOff`. |
| `onStateChanged()` | `() → ()` | Optional, for custom state (§5). |
| `pitchBend`, `controlChange`, `channelPressure` | any | **Rejected.** MIDI expression isn't supported. |
| Any other name |  | Allowed but never called. A listed name with the wrong signature is rejected. |

`setTempo`, `noteOffVelocity` and `aftertouch` are never called. Read tempo from memory (§3).

## 3. Memory map

The host writes every "read" range below before each `process` call. Never write to a "read" or "reserved" range: the host rewrites "read" ranges every block, and "reserved" slots are kept for future use.

| Address | You | Contents |
| --- | --- | --- |
| 0–65535 | own | Stack. |
| 65536 + 4·id, id 0–63 | read | f32 **plain** value of param `id` (already curved, snapped and clamped, §4). |
| 65792–66047 | own | Free for your use (e.g. a param smoothing cache). |
| 66048 | read | f64 project tempo in BPM. Always valid. |
| 66056 | read | f64 song position in quarter notes at block start. Use only when 66104 is non-zero. |
| 66064 | reserved | Don't read or write. |
| 66072 | read | f64 samples per quarter note. Always valid. |
| 66080–66103 | reserved | Don't read or write. |
| 66104 | read | i32 playing flag. Test for non-zero only; 0 means ignore the position. |
| 66108–67363 | own | Free for your use. |
| 69632 + 4·(id − 64), id 64–1023 | read | f32 plain value of params 64 and up. Ends at 73471. |
| 98304–131075 | read | Sidechain region. Never put data, stack or heap here. |
| 98304 + 4·i, i < 4096 | read | f32 sidechain left, same frame index as `inL`. |
| 114688 + 4·i, i < 4096 | read | f32 sidechain right. |
| 131072 | read | i32 sidechain-connected flag. Ignore the sidechain buffers while it is 0. |
| everything else | own | Static data and heap (every range not listed above). |

**Getting a sidechain.** There is no flag to set. If your memory covers 98304–131075 at the end of `init`, you get a sidechain port for the life of the instance; if not, you never do, even if you grow memory later. The 2-page minimum ends at 131071 and doesn't cover it, so a minimal plugin gets no sidechain. If you want one, declare at least 3 initial pages, or grow before `init` returns.

**Audio buffers.** The four `process` buffers live wherever the host puts them; use only the offsets you are given, only during that call. The host keeps them in the page it adds after `init` (§2 Memory). That page belongs to the host: it doesn't count toward sidechain coverage, and memory pages you didn't grow yourself aren't yours.

## 4. Runtime

### Load

1. Instantiate (your `start` section runs).
2. Params are written to memory.
3. `init(sampleRate)`, exactly once per instance. A sample-rate change gives you a fresh instance.
4. `onStateChanged()`, if you export it and the device has custom state.
5. First `process`.

### Each block

1. All params are written as plain values.
2. The transport block is written (66048, 66056, 66072, 66104).
3. If you cover the sidechain region, the flag is written, and the buffers when connected.
4. Note events are delivered.
5. `process(inL, inR, outL, outR, frames)` is called.

`onStateChanged` (§5) also runs between blocks, before the next `process`, never during one.

### What you can rely on

| Topic | Guarantee | Your side |
| --- | --- | --- |
| Block size | `frames` is anything from 1 to 4096 and may change every call. | Handle every size in that range. Don't rely on `maxBlockSize`. |
| Buffers | `inL`, `inR`, `outL`, `outR` are separate, non-overlapping f32 buffers of at least `frames` samples. `inL`/`inR` carry main audio input, zeroed when unconnected. | Write `outL`/`outR` every call. |
| Threading | Calls are synchronous, never concurrent; one instance per device. | None. |
| Param values | Plain values: `min + n^k·(max − min)` (k = 1, 2, 3, 1/2, 1/3 for linear, squared, cubed, sqrt, cbrt) or `exp(ln(min) + n·ln(max/min))` for exponential. Stepped params arrive snapped and clamped. | Don't write param memory. |
| Notes | Only if you export `noteOn`/`noteOff`. All events arrive before `process` and act at block start (no sample offsets). `noteOn` key 0–127, velocity 1–127. Two-argument `noteOff` gets velocity 0–127, 64 when unknown. Every held note is released when the transport stops. | Never expect velocity 0 in `noteOn`. |
| Transport | Tempo and samples per quarter note are always valid and finite. Position at 66056 holds its last value while stopped. | Take bar length from a param or custom state: there is no time signature in the DSP. |
| `reset()` | Called when the transport stops and at the start and end of an offline render. Never after load or on play, so tails carry into playback. A reset that arrives while bypassed or disabled is delivered right before the next process call. | Clear tails and voices. |
| Bypass | You aren't called while bypassed; your time doesn't advance. Main input passes to output dry. An instrument with nothing on its main input is silent. | None. |
| CPU | During real-time playback, hosts should stop a plugin that runs slower than real time over two consecutive 500 ms windows. A single `process` over 250 ms, or instantiation plus `init` over 1 s, may be ended. Offline renders have no budget. | Stay well under real time. |
| Memory | Your own memory is capped at 64 MiB per instance; the host's audio-buffer page comes on top (§2). Upload doesn't check runtime use. | Allocate in `init`; growing during `process` can glitch. |

### Faults

A trap, a call to `abort`, or a non-finite output sample disables the device. Its block output is discarded, it passes the main input through dry, and it shows an error. Hosts should let the user reload it, which creates a fresh instance.

## 5. Custom state

Each device holds one custom state value: a JSON object of at most **64 KiB** (UTF-8), saved with the device and in presets, synced to collaborators, and undoable. The last write replaces the whole value.

### From the UI

- Save with `vstSetCustomState { state }`. A string `state` is stored as-is (normally your JSON text); any other JSON value is stored as its `JSON.stringify` text. A message without `state` is ignored. Your state reaches the DSP only through the saved document: the host sends the first change immediately, then at most one update per second, and the latest value always arrives within about a second. Changes made in the last second before the device is removed or the project closes may be lost.
- Over 64 KiB, the save is refused, the user is warned, and the state is reset to empty.
- You receive the parsed value in `__vstCustomState` / `__spaceMeta.customState` at load, and through `__vstOnCustomState(value)` when it changes from elsewhere or on `vstGetCustomState`.
- When there is no state, both globals are unset and `__vstOnCustomState` receives `undefined`. If the stored text isn't valid JSON, you receive it as a string.
- UI defaults aren't state until the UI writes them.

### From the DSP

- Export `onStateChanged()` and import `getStateString` / `getStateInt`. Call the imports **only** inside `onStateChanged`.
- `onStateChanged` runs after `init` when state exists, and after every change (your UI, undo, redo, a collaborator, an oversized-write reset). It runs between blocks, at most once per block, on the audio thread and against your CPU budget.
- Keys are the object's top-level keys, given as UTF-8 bytes; arrays aren't flattened.
- `getStateString(keyPtr, keyLen, outPtr, outCap)` writes the raw string for strings and JSON text for other values, as UTF-8 with no NUL, truncated to the first `outCap` bytes. It returns the number of bytes written: 0 for an empty value, -1 for a missing key. Truncation isn't signalled and can split a UTF-8 sequence, so size `outCap` for your largest value. A negative `keyLen` or `outCap` counts as 0. A key range outside memory, or an output range outside memory for the bytes actually written, is a fault.
- `getStateInt(keyPtr, keyLen, default)` returns the number truncated toward zero (3.7 → 3, −3.7 → −3), or `default` when the key is missing or not a JSON number (`true`, `"5"`, objects and arrays count as non-numeric).
- **Empty state is normal:** a device whose UI never wrote state (for example, it was never opened), or a reset. State that was written is stored with the device and delivered to the DSP everywhere, offline renders included, but the host never runs the UI to produce or refresh it. Carry your own defaults in the DSP.

## 6. UI

Every plugin must ship a UI (the html field): it is how people use the plugin. The DSP, in turn, must work without the UI: the host runs it whether or not the UI is open, users open and close the UI at any time, and offline renders never load it. Its container is up to the host.

The UI receives no param metadata: embed the names, ranges, curves and defaults you display. To convert between plain and normalized values, use the formulas in §1 (Parameters).

### Sandbox

- Ship one self-contained HTML document: inline scripts and styles, no external URLs.
- It runs in a sandboxed iframe with an opaque origin.
- Allowed: inline `<script>` and `<style>`, `eval`, WebAssembly, canvas, inline SVG, `data:` images, fonts and styles, `blob:` images, styles and media.
- Not available: workers, all network loads, nested frames, `<object>`/`<embed>`, form submission, `<base>`, WebRTC, `navigator.mediaDevices`, storage and cookies, popups and navigation, and device APIs such as camera, microphone, MIDI, clipboard and fullscreen.

### Size

Hosts open the UI at **800×600 CSS px** by default. To use another size, post `{ type: "resize", width, height }` (CSS px, either field optional) to `window.parent`. Keep the size within Studio's range: width 240–1600, height at most 1400. Studio clamps requests outside it, so a UI laid out larger gets cut off or scrolls. Set the size once and draw within it: zooming or panning the Studio view doesn't change your UI's viewport.

### Globals available at startup

| Global | Contents |
| --- | --- |
| `window.IPlugSendMsg(message)` | Send a message to the host. |
| `window.__spaceMeta.initialParams` | `{ "<id>": normalized }` for every param. |
| `window.__spaceMeta.customState`, `window.__vstCustomState` | Parsed custom state; unset when there is none. |

### Message format

Call `IPlugSendMsg` with a plain object whose `msg` key is the message name, and whose other keys are the message's fields:

```js
IPlugSendMsg({ msg: "BPCFUI", paramIdx: 2 })
IPlugSendMsg({ msg: "SPVFUI", paramIdx: 2, value: 0.75 })
IPlugSendMsg({ msg: "EPCFUI", paramIdx: 2 })
IPlugSendMsg({ msg: "vstSetCustomState", state: JSON.stringify({ preset: "A" }) })
```

`paramIdx` must be an integer; messages with a missing or non-integer `paramIdx` are ignored. This includes `BPCFUI` and `EPCFUI`.

A single `SPVFUI` on its own is a complete edit (one undo step): use it for wheel steps, key presses, typed values and double-click resets. Wrap `SPVFUI` messages in `BPCFUI` … `EPCFUI` only for continuous gestures such as drags, so the whole drag is one undo step.

### Messages you send

| Message | Effect |
| --- | --- |
| `SPVFUI { paramIdx, value }` | Set a param to a normalized `value`, a finite number, clamped to \[0, 1\] (non-finite values and unknown ids ignored). |
| `BPCFUI { paramIdx }` / `EPCFUI { paramIdx }` | Begin / end a continuous gesture; edits within it are one undo step. |
| `vstSetCustomState { state }` | Save custom state (§5). |
| `vstGetCustomState` | Answered with `__vstOnCustomState`. |
| `vstGetTransport` | Answered with `__vstOnTransport`. |
| `vstGetState` | Answered with `__vstOnState`. |
| `vstPickAudioFile`, `vstDropAudioFile`, `vstInspectAudioFile` | Always denied: audio files aren't supported. Answered with `__vstOnAudioFilePicked({ path: null })`, `__vstOnAudioFileDropped({ path: null })` and `__vstOnAudioFileInspected({ path, loaded: false, missing: true, error })` with the requested `path`. |
| `PERMISSION_REQUEST` | Always answered with `{ type: "PERMISSION_DENIED" }`. |
| Anything else | Ignored. |

### Functions the host calls on your `window`

Define the ones you need; missing ones are skipped.

| Function | When |
| --- | --- |
| `SPVFD(paramIdx, normalized)` | Every param change from any source, including echoes of your own edits. Stepped values arrive snapped. |
| `SMMFD(status, key, velocity)` | May arrive for notes the device plays. Tolerate it. |
| `__vstOnTransport({ tempo, ppqPos, samplePos, samplesPerBeat, isPlaying, timeSigNumerator, timeSigDenominator, … })` | After load, on request, and while open whenever the position, play state, tempo or time signature changes. No rate is guaranteed; don't depend on one. Optional fields (`isLooping`, `cycleStart`, `cycleEnd`, `lastBarBeat`, `isOffline`) may be missing. |
| `__vstOnState({ host, api, sampleRate, maxBlockSize, isOffline, track? })` | After load and on request. `maxBlockSize` is informational only. |
| `__vstOnCustomState(value)` | Custom state changed elsewhere, or on request. |
| `__vstOnProcessorBuffers({ name: number[] })` | Every registered buffer, keyed by name, roughly 30 times a second while open. The rate isn't guaranteed; don't depend on it. |

### Exposed buffers (DSP → UI)

- Register in `init` with `hostExposeBuffer(namePtr, nameLen, ptr, floatCount)`. Calls from `start` or after `init` are ignored. Returns 1 on success, 0 if refused.
- **Limits:** at most 16 buffers and **2048 floats** in total. Each buffer has at least 1 float, lies inside memory, starts at a 4-byte-aligned `ptr`, and has a 1–32 character name from `[A-Za-z0-9_-]`. The name is ASCII, so `nameLen` is its byte count.
- Re-registering a name replaces that buffer. A refused call changes nothing.
- The host copies buffers between blocks and sends them at a variable, best-effort rate. **Hold short events** (peaks, triggers) long enough for the UI to see them, e.g. with peak hold or decay.
- Names and values reach the UI unchanged.

## Appendix: toolchain hints

Practical notes for building with the configuration in the next appendix; they aren't contract rules. Each was checked with clang 18.1 / lld 18 and Rust 1.83 against the upload validator.

- **Declaring `env.*` imports.** In C: `__attribute__((import_module("env"), import_name("getStateInt"))) int getStateInt(const char *key, int keyLen, int def);`. In Rust: `#[link(wasm_import_module = "env")] extern "C" { fn getStateInt(key: *const u8, key_len: i32, default: i32) -> i32; }`. Both link without `--allow-undefined`. In C, a function declared without the attribute fails the link as an undefined symbol.
- **Rust `std` is fine.** On `wasm32-unknown-unknown`, `std` adds no imports: `f32::exp`, `tanh`, `sin`, `powf`, `ln`, `sqrt` and `Vec` are compiled into the module. A panic, including a failed bounds check, traps with `unreachable`, which is a fault (§4). You need neither `no_std` nor a `#[panic_handler]`.
- **C has no libm.** With `-nostdlib -ffreestanding` there is no `<math.h>` and no math library, so `expf`, `logf`, `powf`, `sinf`, `tanhf`, `roundf`, `fmodf`, `fminf` and `fmaxf` fail to link. These builtins compile to wasm instructions and need nothing: `__builtin_fabsf`, `__builtin_sqrtf`, `__builtin_floorf`, `__builtin_ceilf`, `__builtin_truncf`, `__builtin_nearbyintf`, `__builtin_rintf` and `__builtin_copysignf`, plus `__builtin_sqrt` and `__builtin_fabs` for doubles. Use the `__builtin_` names: under `-ffreestanding`, plain `sqrtf()` is an undefined symbol. Write min and max as `a < b ? a : b`, and bring your own `exp`, `log`, `pow`, `sin` and `tanh`.
- **Build optimised.** `-O0` and Rust debug builds fail upload: their `getAbiVersion` and `getNumParams` bodies aren't exactly `i32.const N`. `-O1`, `-O2`, `-Os` and `cargo build --release` pass.
- **Keep the name section.** Upload finds the stack pointer through the `__stack_pointer` export or the name section (§2). `--strip-all`, Rust's `strip = true` and other stripping tools remove the name section, and upload then skips the stack check, so a misplaced stack goes unnoticed. If you strip, also export the stack pointer: `-Wl,--export=__stack_pointer` in C, `-C link-arg=--export=__stack_pointer` in Rust.

## Appendix: toolchain configuration

These settings produce a module that meets §2 and §3: no imports other than the contract's `env.*` functions, one exported memory, the stack first (initial stack pointer 65536, growing down into 0–65535) and static data above the host ranges.

Use plain clang/wasm-ld or Rust targeting `wasm32-unknown-unknown`. Don't use **Emscripten** (it emits JS glue and `env`/WASI imports) or **wasm-bindgen** (it generates JS bindings and imports): their modules don't pass upload.

**C/C++: clang with wasm-ld**

```sh
clang --target=wasm32 -O2 -nostdlib -ffreestanding -mbulk-memory \
  -Wl,--no-entry \
  -Wl,--export=init -Wl,--export=process -Wl,--export=getAbiVersion -Wl,--export=getNumParams \
  -Wl,--export-memory \
  -Wl,--stack-first -Wl,-z,stack-size=65536 \
  -Wl,--global-base=131076 \
  -Wl,--initial-memory=1048576 -Wl,--max-memory=67108864 \
  -o plugin.wasm plugin.c
```

- `-nostdlib -ffreestanding` leave out libc, so nothing is imported except the `env.*` functions you declare (toolchain hints). Don't pass `--allow-undefined`: an undefined symbol then fails the link instead of becoming an import. `-mbulk-memory` turns compiler-generated `memcpy`/`memset` into `memory.copy`/`memory.fill`.
- Add an `--export=` for each optional export you implement (`reset`, `noteOn`, `noteOff`, `onStateChanged`).
- `--global-base=131076` puts static data above the sidechain region. Without a sidechain, `73472` also works; then keep static data below 98304.
- `--initial-memory` is a multiple of 64 KiB, at least 2 pages, and must cover your data. `--max-memory` is optional.
- Add `-msimd128` for fixed-width SIMD. Don't enable relaxed SIMD, tail calls, exceptions, atomics/threads or extended-const.

**Rust: `wasm32-unknown-unknown`**

`Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib"]

[profile.release]
panic = "abort"
```

`.cargo/config.toml`:

```toml
[build]
target = "wasm32-unknown-unknown"

[target.wasm32-unknown-unknown]
rustflags = [
  "-C", "link-arg=--stack-first",
  "-C", "link-arg=-zstack-size=65536",
  "-C", "link-arg=--global-base=131076",
  "-C", "link-arg=--initial-memory=1048576",
  "-C", "link-arg=--max-memory=67108864",
  # "-C", "target-feature=+simd128",
]
```

- Export each function as `#[no_mangle] pub extern "C" fn init(sample_rate: f32)` (`#[unsafe(no_mangle)]` in edition 2024). The memory is exported as `memory` by default.
- The link args go to wasm-ld directly, without `-Wl,`. The stack size is required: Rust's default 1 MiB stack puts the stack pointer at 1048576, which upload rejects.
- Rust also exports `__data_end` and `__heap_base`. Other exports are allowed and never called.
