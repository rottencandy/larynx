# Larynx

A physically modelled voice synthesizer, packaged as an `.fmx` instrument plugin for Audiotool NXS.

Each voice is a glottal pulse source feeding a waveguide vocal tract with an oral and nasal branch, after Neil Thapen's Pink Trombone. On top of that sit a phoneme sequencer that sings lyrics typed into the UI ("Speak", free-running, tempo-synced or one syllable per note), choir unison, onset consonants, and a talkbox mode driven by the audio input.

## Layout

- `dsp/`: the Rust DSP, compiled to `wasm32-unknown-unknown`
- `ui/index.html`: the plugin UI
- `params.json`: parameter definitions, shared by the DSP and the UI
- `tools/`: build, validation, offline test host and browser preview
- `fmx-author-contract.md`: the NXS `.fmx` plugin specification this targets

## Requirements

- Rust with the wasm target: `rustup target add wasm32-unknown-unknown`
- Node.js

## Usage

```sh
npm run build     # builds out/larynx.fmx and out/preview.html, then validates the .fmx
npm run validate  # checks out/larynx.fmx against the author's contract
npm test          # formant, sample-rate, CPU and fuzz tests, and demo renders to out/wav/
```

`node tools/test.mjs <formants|rates|cpu|fuzz|demos>` runs a single test group.

Open `out/preview.html` in a browser to play the plugin without NXS, using the A–K keys.
