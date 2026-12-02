//! Larynx: a physically modelled voice synthesizer for Audiotool NXS.
//!
//! Signal chain per voice (after Neil Thapen's Pink Trombone):
//!   LF-model glottal pulse + aspiration noise
//!     -> Kelly-Lochbaum waveguide vocal tract (oral + nasal branch)
//!     -> lips + nostrils
//! with turbulence noise injected at narrow constrictions and a burst
//! transient whenever a full closure opens.
//!
//! On top sits a phoneme sequencer ("Speak"), choir unison, onset
//! consonants and an external-input excitation (talkbox).

#![allow(static_mut_refs, non_snake_case)]

use core::f32::consts::PI;

// ---------------------------------------------------------------------------
// Sizes
// ---------------------------------------------------------------------------

const MAXV: usize = 8;
const GHOST: usize = MAXV;
const NV: usize = MAXV + 1;
const MAXN: usize = 136;
const MAXNOSE: usize = 88;
const CTRL: usize = 64;
const MAXTOK: usize = 64;
const MAXPH: usize = 12;
const MAXTRANS: usize = 6;
const MAXTURB: usize = 2;
const SCOPE_N: usize = 512;
const INFO_N: usize = 16;
const TRACT_BUF_N: usize = 4 + 2 * MAXN;
const NOSE_BUF_N: usize = 2 * MAXNOSE;
const NUM_PARAMS: i32 = 29;

const GLOTTAL_REFL: f32 = 0.75;
const LIP_REFL: f32 = -0.85;
const MASTER: f32 = 1.4;
/// Decaying state below this is snapped to zero so it never turns denormal.
const FLUSH: f32 = 1e-15;

const DEFAULT_SEQ: &[u8] = b"ha le lu ya";

#[link(wasm_import_module = "env")]
extern "C" {
    fn hostExposeBuffer(name: *const u8, name_len: i32, ptr: *const f32, count: i32) -> i32;
    fn getStateString(key: *const u8, key_len: i32, out: *mut u8, cap: i32) -> i32;
}

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Params {
    tongue_pos: f32,
    tongue_h: f32,
    c_pos: f32,
    c_amt: f32,
    lip: f32,
    velum: f32,
    tense: f32,
    breath: f32,
    vib_depth: f32,
    vib_rate: f32,
    wobble: f32,
    glide: f32,
    attack: f32,
    release: f32,
    onset: i32,
    mode: i32,
    choir: i32,
    detune: f32,
    spread: f32,
    size: f32,
    fric: f32,
    speak_mode: i32,
    speak_rate: f32,
    speak_div: i32,
    artic: f32,
    input: f32,
    transpose: f32,
    vel_sens: f32,
    gain: f32,
}

fn rd(id: usize, lo: f32, hi: f32, def: f32) -> f32 {
    let addr = if id < 64 { 65536 + 4 * id } else { 69632 + 4 * (id - 64) };
    let v = unsafe { core::ptr::read_volatile(addr as *const f32) };
    if v.is_finite() {
        v.max(lo).min(hi)
    } else {
        def
    }
}

fn rdi(id: usize, lo: i32, hi: i32, def: i32) -> i32 {
    rd(id, lo as f32, hi as f32, def as f32).round() as i32
}

impl Params {
    fn read() -> Params {
        Params {
            tongue_pos: rd(0, 0.0, 1.0, 0.0),
            tongue_h: rd(1, 0.0, 1.0, 0.74),
            c_pos: rd(2, 0.0, 1.0, 0.8),
            c_amt: rd(3, 0.0, 1.0, 0.0),
            lip: rd(4, 0.0, 1.0, 0.0),
            velum: rd(5, 0.0, 1.0, 0.0),
            tense: rd(6, 0.0, 1.0, 0.6),
            breath: rd(7, 0.0, 1.0, 0.5),
            vib_depth: rd(8, 0.0, 100.0, 10.0),
            vib_rate: rd(9, 1.0, 12.0, 6.0),
            wobble: rd(10, 0.0, 1.0, 0.3),
            glide: rd(11, 0.0, 2000.0, 0.0),
            attack: rd(12, 1.0, 3000.0, 30.0),
            release: rd(13, 5.0, 5000.0, 250.0),
            onset: rdi(14, 0, 6, 0),
            mode: rdi(15, 0, 2, 0),
            choir: rdi(16, 1, 4, 1),
            detune: rd(17, 0.0, 50.0, 12.0),
            spread: rd(18, 0.0, 1.0, 0.6),
            size: rd(19, 0.7, 1.4, 1.0),
            fric: rd(20, 0.0, 1.0, 0.5),
            speak_mode: rdi(21, 0, 3, 0),
            speak_rate: rd(22, 0.25, 16.0, 3.0),
            speak_div: rdi(23, 0, 5, 3),
            artic: rd(24, 3.0, 80.0, 15.0),
            input: rd(25, 0.0, 1.0, 0.0),
            transpose: rd(26, -24.0, 24.0, 0.0).round(),
            vel_sens: rd(27, 0.0, 1.0, 0.5),
            gain: rd(28, -36.0, 12.0, 0.0),
        }
    }
}

// ---------------------------------------------------------------------------
// Small DSP helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    /// Constant 0 dB peak gain band-pass (same as WebAudio's "bandpass").
    fn bandpass(f: f32, q: f32, sr: f32) -> Biquad {
        let w0 = 2.0 * PI * (f / sr).min(0.49);
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Biquad {
            b0: alpha / a0,
            b2: -alpha / a0,
            a1: -2.0 * w0.cos() / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline(always)]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = -self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

#[inline(always)]
fn rnd(s: &mut u32) -> f32 {
    let mut x = *s;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *s = x;
    (x as f32) * (2.0 / 4294967296.0) - 1.0
}

fn hash(i: i64, seed: u32) -> f32 {
    let mut h = (i as u32).wrapping_mul(0x9E37_79B1) ^ seed.wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h as f32) * (2.0 / 4294967296.0) - 1.0
}

/// Smooth 1D gradient noise in roughly [-1, 1].
fn noise1(x: f64, seed: u32) -> f32 {
    let fl = x.floor();
    let f = (x - fl) as f32;
    let i = fl as i64;
    let v0 = hash(i, seed) * f;
    let v1 = hash(i + 1, seed) * (f - 1.0);
    let u = f * f * (3.0 - 2.0 * f);
    (v0 + u * (v1 - v0)) * 2.0
}

#[inline(always)]
fn move_towards(c: f32, t: f32, up: f32, down: f32) -> f32 {
    if c < t {
        (c + up).min(t)
    } else {
        (c - down).max(t)
    }
}

#[inline(always)]
fn clamp01(x: f32) -> f32 {
    x.max(0.0).min(1.0)
}

#[inline(always)]
fn flush(x: f32) -> f32 {
    if x.abs() < FLUSH {
        0.0
    } else {
        x
    }
}

fn flush_all(xs: &mut [f32]) {
    for x in xs.iter_mut() {
        *x = flush(*x);
    }
}

/// exp(x) to about 2e-7 relative error. Results below 2^-125 return 0 instead of a denormal.
#[inline(always)]
fn fast_exp(x: f32) -> f32 {
    let y = x * core::f32::consts::LOG2_E;
    let yc = y.max(-125.0).min(127.0);
    let n = (yc + 0.5).floor();
    let f = yc - n;
    let p = 1.0
        + f * (0.693_147_2
            + f * (0.240_226_5
                + f * (0.055_504_11 + f * (0.009_618_129 + f * (0.001_333_355 + f * 0.000_154_035_3)))));
    let r = p * f32::from_bits(((n as i32 + 127) << 23) as u32);
    if y < -125.0 {
        0.0
    } else {
        r
    }
}

/// sin(x) to about 1e-7 absolute error for |x| up to a few thousand.
#[inline(always)]
fn fast_sin(x: f32) -> f32 {
    const TAU: f32 = 2.0 * PI;
    let x = x - TAU * (x * (1.0 / TAU) + 0.5).floor();
    let h = 0.5 * PI;
    let x = if x > h { PI - x } else if x < -h { -PI - x } else { x };
    let x2 = x * x;
    x * (1.0
        + x2 * (-1.666_666_7e-1
            + x2 * (8.333_333e-3 + x2 * (-1.984_127e-4 + x2 * (2.755_731_9e-6 + x2 * -2.505_210_8e-8)))))
}

// ---------------------------------------------------------------------------
// Phonemes. Positions use Pink Trombone's 44-segment tract units.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Ph {
    vowel: bool,
    ti: f32, // tongue index, < 0 means "follow context"
    td: f32, // tongue diameter
    ci: f32, // constriction index, < 0 means none
    cd: f32, // constriction raw diameter
    lip: f32,
    velum: f32,
    voice: f32,
    fric: f32,
    asp: f32,
}

const X: f32 = -1.0;

const fn vw(ti: f32, td: f32, lip: f32) -> Ph {
    Ph { vowel: true, ti, td, ci: X, cd: 3.0, lip, velum: 0.0, voice: 1.0, fric: 0.0, asp: 0.0 }
}

#[allow(clippy::too_many_arguments)]
const fn cn(ti: f32, td: f32, ci: f32, cd: f32, lip: f32, velum: f32, voice: f32, fric: f32, asp: f32) -> Ph {
    Ph { vowel: false, ti, td, ci, cd, lip, velum, voice, fric, asp }
}

const PH_REST: usize = 30;

const PH: [Ph; 31] = [
    vw(12.9, 2.43, 0.0),                           // 0  a   father
    vw(19.0, 2.95, 0.0),                           // 1  A   cat
    vw(23.5, 2.75, 0.0),                           // 2  e   bed
    vw(20.5, 2.9, 0.0),                            // 3  E   about (schwa)
    vw(27.2, 2.15, 0.0),                           // 4  i   see
    vw(25.0, 2.55, 0.0),                           // 5  I   sit
    vw(16.5, 2.35, 0.65),                          // 6  o   go
    vw(14.0, 2.45, 0.45),                          // 7  O   law
    vw(20.0, 2.15, 0.75),                          // 8  u   boot
    vw(19.0, 2.35, 0.55),                          // 9  U   put
    cn(X, 0.0, X, 3.0, 1.0, 1.0, 1.0, 0.0, 0.0),   // 10 m
    cn(X, 0.0, 36.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0), // 11 n
    cn(X, 0.0, 21.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0), // 12 ng
    cn(X, 0.0, X, 3.0, 1.0, 0.0, 1.0, 0.0, 0.0),   // 13 b
    cn(X, 0.0, X, 3.0, 1.0, 0.0, 0.0, 0.0, 0.6),   // 14 p
    cn(X, 0.0, 36.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0), // 15 d
    cn(X, 0.0, 36.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.6), // 16 t
    cn(X, 0.0, 21.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0), // 17 g
    cn(X, 0.0, 21.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.6), // 18 k
    cn(X, 0.0, 38.0, 0.5, 0.0, 0.0, 0.0, 1.0, 0.0), // 19 s
    cn(X, 0.0, 38.0, 0.5, 0.0, 0.0, 1.0, 0.8, 0.0), // 20 z
    cn(X, 0.0, 34.0, 0.5, 0.35, 0.0, 0.0, 1.0, 0.0), // 21 sh
    cn(X, 0.0, 41.0, 0.5, 0.0, 0.0, 0.0, 0.8, 0.0), // 22 f
    cn(X, 0.0, 41.0, 0.5, 0.0, 0.0, 1.0, 0.6, 0.0), // 23 v
    cn(X, 0.0, 39.5, 0.55, 0.0, 0.0, 0.0, 0.7, 0.0), // 24 th
    cn(X, 0.0, X, 3.0, 0.0, 0.0, 0.0, 0.0, 1.0),   // 25 h
    cn(X, 0.0, 35.5, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0), // 26 l
    cn(23.0, 2.6, 32.5, 1.3, 0.3, 0.0, 1.0, 0.0, 0.0), // 27 r
    cn(20.0, 2.1, X, 3.0, 0.85, 0.0, 1.0, 0.0, 0.0), // 28 w
    cn(27.8, 2.05, X, 3.0, 0.0, 0.0, 1.0, 0.0, 0.0), // 29 y
    cn(X, 0.0, X, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0),   // 30 rest
];

/// Articulation target shared by all voices.
#[derive(Clone, Copy)]
struct Art {
    ti: f32,
    td: f32,
    ci: f32,
    cd: f32,
    cgain: f32,
    lip: f32,
    velum: f32,
    voice: f32,
    asp: f32,
}

struct Speak {
    tok: [[u8; MAXPH]; MAXTOK],
    len: [u8; MAXTOK],
    ntok: usize,
    step: usize,
    t: f32,
    started: bool,
    last_ti: f32,
    last_td: f32,
    cur_step: i32,
    cur_ph: i32,
}

impl Speak {
    fn parse(&mut self, s: &[u8]) {
        self.ntok = 0;
        let mut cur = [0u8; MAXPH];
        let mut cl = 0usize;
        let mut i = 0usize;
        while i <= s.len() {
            let c = if i < s.len() { s[i] } else { b' ' };
            let next = if i + 1 < s.len() { s[i + 1].to_ascii_lowercase() } else { 0 };
            let mut ph = [255u8; 2];
            let mut adv = 1;
            let lc = c.to_ascii_lowercase();
            match c {
                b' ' | b'\t' | b'\n' | b'\r' | b',' | b'/' | b'|' => {
                    if cl > 0 && self.ntok < MAXTOK {
                        self.tok[self.ntok] = cur;
                        self.len[self.ntok] = cl as u8;
                        self.ntok += 1;
                    }
                    cl = 0;
                }
                b'a' => ph[0] = 0,
                b'A' => ph[0] = 1,
                b'e' => ph[0] = 2,
                b'E' | b'@' => ph[0] = 3,
                b'i' => ph[0] = 4,
                b'I' => ph[0] = 5,
                b'o' => ph[0] = 6,
                b'O' => ph[0] = 7,
                b'u' => ph[0] = 8,
                b'U' => ph[0] = 9,
                b'-' | b'_' | b'.' => ph[0] = PH_REST as u8,
                _ => {
                    match (lc, next) {
                        (b's', b'h') => { ph[0] = 21; adv = 2; }
                        (b'n', b'g') => { ph[0] = 12; adv = 2; }
                        (b't', b'h') => { ph[0] = 24; adv = 2; }
                        (b'c', b'h') => { ph = [16, 21]; adv = 2; }
                        (b'm', _) => ph[0] = 10,
                        (b'n', _) => ph[0] = 11,
                        (b'b', _) => ph[0] = 13,
                        (b'p', _) => ph[0] = 14,
                        (b'd', _) => ph[0] = 15,
                        (b't', _) => ph[0] = 16,
                        (b'g', _) => ph[0] = 17,
                        (b'k', _) | (b'c', _) | (b'q', _) => ph[0] = 18,
                        (b'x', _) => ph = [18, 19],
                        (b's', _) => ph[0] = 19,
                        (b'z', _) => ph[0] = 20,
                        (b'f', _) => ph[0] = 22,
                        (b'v', _) => ph[0] = 23,
                        (b'h', _) => ph[0] = 25,
                        (b'l', _) => ph[0] = 26,
                        (b'r', _) => ph[0] = 27,
                        (b'w', _) => ph[0] = 28,
                        (b'y', _) | (b'j', _) => ph[0] = 29,
                        _ => {}
                    }
                }
            }
            for &p in ph.iter() {
                if p != 255 && cl < MAXPH {
                    cur[cl] = p;
                    cl += 1;
                }
            }
            i += adv;
        }
        self.step = 0;
        self.t = 0.0;
        self.started = false;
    }

    fn advance_free(&mut self, dt: f32, len: f32) {
        self.t += dt;
        if self.t >= len {
            self.t -= len;
            if self.t >= len {
                self.t = 0.0;
            }
            self.step = (self.step + 1) % self.ntok.max(1);
        }
    }

    /// Picks the phoneme sounding at time `t` within the current token and
    /// the tongue shape to use with it (consonants borrow from vowels).
    fn select(&mut self, len: f32) -> (usize, f32, f32) {
        let step = self.step.min(MAXTOK - 1);
        let n = self.len[step] as usize;
        if n == 0 {
            return (PH_REST, self.last_ti, self.last_td);
        }
        let tk = self.tok[step];
        let mut nc = 0usize;
        let mut nv = 0usize;
        for &p in tk[..n].iter() {
            if PH[p as usize].vowel {
                nv += 1;
            } else {
                nc += 1;
            }
        }
        let mut tc = 0.06f32;
        let tv;
        if len.is_finite() {
            tc = tc.min(0.5 * len / nc.max(1) as f32);
            tv = if nv > 0 { ((len - nc as f32 * tc) / nv as f32).max(0.02) } else { 0.0 };
        } else {
            tv = 0.16;
        }
        let mut acc = 0.0;
        let mut idx = n - 1;
        for (k, &p) in tk[..n].iter().enumerate() {
            let d = if PH[p as usize].vowel { tv } else { tc };
            if self.t < acc + d {
                idx = k;
                break;
            }
            acc += d;
        }
        let ph = tk[idx] as usize;
        let mut found = if PH[ph].ti >= 0.0 { Some(ph) } else { None };
        if found.is_none() {
            found = tk[idx + 1..n].iter().map(|&p| p as usize).find(|&p| PH[p].ti >= 0.0);
        }
        if found.is_none() {
            found = tk[..idx].iter().rev().map(|&p| p as usize).find(|&p| PH[p].ti >= 0.0);
        }
        if let Some(f) = found {
            self.last_ti = PH[f].ti;
            self.last_td = PH[f].td;
        }
        (ph, self.last_ti, self.last_td)
    }
}

// ---------------------------------------------------------------------------
// Voice: glottis + tract
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Transient {
    pos: usize,
    steps: u32,
    a: f32,
    on: bool,
}

#[derive(Clone, Copy)]
struct Turb {
    i: usize,
    w0: f32,
    w1: f32,
}

#[derive(Clone, Copy)]
struct Ctx {
    inv_sr: f32,
    steps: usize,
    lam0: f32,
    dlam: f32,
    sub: f32,
    v0: f32,
    v1: f32,
    a0: f32,
    a1: f32,
    breath2: f32,
    input: f32,
    att: f32,
    rel: f32,
    trans_decay: f32,
    trans_steps: u32,
    out_scale: f32,
}

struct Voice {
    active: bool,
    gate: bool,
    fresh: bool,
    snap: bool,
    key: i32,
    age: u32,
    vel: f32,
    offset: f32,
    size_mul: f32,
    cgain: f32,
    gl: f32,
    gr: f32,
    seed: u32,
    env: f32,
    idle: f32,
    semis: f32,

    tiw: f32,
    wave_len: f32,
    old_freq: f32,
    new_freq: f32,
    old_tense: f32,
    new_tense: f32,
    total: f64,
    vib_phase: f32,
    alpha: f32,
    e0: f32,
    eps: f32,
    shift: f32,
    delta: f32,
    te: f32,
    omega: f32,
    tense_ui: f32,
    asp_tense: f32,
    loudness: f32,
    vel_amp: f32,
    asp_wob: f32,
    noise_mod: f32,
    ovoice_prev: f32,
    ovoice: f32,
    oasp_prev: f32,
    oasp: f32,
    onset_kind: i32,
    onset_t: f32,

    rng: u32,
    asp_bp: Biquad,
    fric_bp: Biquad,

    n: usize,
    nose_len: usize,
    nose_start: usize,
    scale: f32,
    diam: [f32; MAXN],
    target: [f32; MAXN],
    r: [f32; MAXN],
    l: [f32; MAXN],
    refl: [f32; MAXN + 1],
    drefl: [f32; MAXN + 1],
    jr: [f32; MAXN + 1],
    jl: [f32; MAXN + 1],
    amp: [f32; MAXN],
    nose_diam: [f32; MAXNOSE],
    nose_r: [f32; MAXNOSE],
    nose_l: [f32; MAXNOSE],
    nose_refl: [f32; MAXNOSE + 1],
    nose_jr: [f32; MAXNOSE + 1],
    nose_jl: [f32; MAXNOSE + 1],
    nose_amp: [f32; MAXNOSE],
    refl_left: f32,
    refl_right: f32,
    refl_nose: f32,
    drefl_left: f32,
    drefl_right: f32,
    drefl_nose: f32,
    last_obstruction: i32,
    trans: [Transient; MAXTRANS],
    turb: [Turb; MAXTURB],
    nturb: usize,
    lip_out: f32,
    nose_out: f32,
}

impl Voice {
    fn reseed(&mut self, seed: u32) {
        self.seed = seed;
        self.rng = seed.wrapping_mul(2_654_435_761) | 1;
    }

    fn init(&mut self, seed: u32, sr: f32) {
        self.reseed(seed);
        self.asp_bp = Biquad::bandpass(500.0, 0.5, sr);
        self.fric_bp = Biquad::bandpass(1000.0, 0.5, sr);
        self.n = 0;
        self.set_n(44);
        self.nose_diam[0] = 0.01;
        self.fresh = true;
        self.old_freq = 110.0;
        self.new_freq = 110.0;
        self.old_tense = 0.6;
        self.new_tense = 0.6;
        self.tense_ui = 0.6;
        self.setup_wave(1.0);
        self.ovoice = 1.0;
        self.ovoice_prev = 1.0;
        self.size_mul = 1.0;
        self.cgain = 1.0;
        self.gl = 1.0;
        self.gr = 1.0;
        self.last_obstruction = -1;
    }

    fn clear_waves(&mut self) {
        self.r = [0.0; MAXN];
        self.l = [0.0; MAXN];
        self.jr = [0.0; MAXN + 1];
        self.jl = [0.0; MAXN + 1];
        self.amp = [0.0; MAXN];
        self.nose_r = [0.0; MAXNOSE];
        self.nose_l = [0.0; MAXNOSE];
        self.nose_jr = [0.0; MAXNOSE + 1];
        self.nose_jl = [0.0; MAXNOSE + 1];
        self.nose_amp = [0.0; MAXNOSE];
        for t in self.trans.iter_mut() {
            t.on = false;
        }
        self.asp_bp.z1 = 0.0;
        self.asp_bp.z2 = 0.0;
        self.fric_bp.z1 = 0.0;
        self.fric_bp.z2 = 0.0;
        self.lip_out = 0.0;
        self.nose_out = 0.0;
    }

    fn set_n(&mut self, want: usize) {
        let n = want.clamp(12, MAXN - 1);
        if n == self.n {
            return;
        }
        let old = self.n;
        self.n = n;
        self.scale = n as f32 / 44.0;
        let old_nl = self.nose_len;
        let nl = ((28.0 * self.scale).round() as usize).clamp(4, MAXNOSE - 1);
        self.nose_len = nl;
        self.nose_start = n - nl + 1;
        for i in 1..nl {
            let d = 2.0 * (i as f32 / nl as f32);
            let dia = if d < 1.0 { 0.4 + 1.6 * d } else { 0.5 + 1.5 * (2.0 - d) };
            self.nose_diam[i] = dia.min(1.9);
        }
        if old > 0 && n > old {
            let edge = self.diam[old - 1];
            for i in old..n {
                self.diam[i] = edge;
                self.r[i] = 0.0;
                self.l[i] = 0.0;
                self.refl[i] = 0.0;
                self.drefl[i] = 0.0;
            }
        }
        if nl > old_nl {
            for i in old_nl..nl {
                self.nose_r[i] = 0.0;
                self.nose_l[i] = 0.0;
            }
        }
        for t in self.trans.iter_mut() {
            if t.pos >= n {
                t.on = false;
            }
        }
        self.nturb = 0;
    }

    // --- glottis -----------------------------------------------------------

    fn setup_wave(&mut self, lam: f32) {
        let freq = (self.old_freq * (1.0 - lam) + self.new_freq * lam).max(20.0).min(5000.0);
        let tense = self.old_tense * (1.0 - lam) + self.new_tense * lam;
        let rd = (3.0 * (1.0 - tense)).max(0.5).min(2.7);
        self.wave_len = 1.0 / freq;

        let ra = -0.01 + 0.048 * rd;
        let rk = 0.224 + 0.118 * rd;
        let rg = (rk / 4.0) * (0.5 + 1.2 * rk) / (0.11 * rd - ra * (0.5 + 1.2 * rk));
        let ta = ra;
        let tp = 1.0 / (2.0 * rg);
        let te = tp + tp * rk;
        let eps = 1.0 / ta;
        let shift = (-eps * (1.0 - te)).exp();
        let delta = 1.0 - shift;
        let rhs = ((1.0 / eps) * (shift - 1.0) + (1.0 - te) * shift) / delta;
        let lower = -(te - tp) / 2.0 + rhs;
        let upper = -lower;
        let omega = PI / tp;
        let s = (omega * te).sin();
        let y = -PI * s * upper / (tp * 2.0);
        let z = y.ln();
        let alpha = z / (tp / 2.0 - te);
        let e0 = -1.0 / (s * (alpha * te).exp());
        if e0.is_finite() && alpha.is_finite() {
            self.alpha = alpha;
            self.e0 = e0;
            self.eps = eps;
            self.shift = shift;
            self.delta = delta;
            self.te = te;
            self.omega = omega;
        }
    }

    #[inline(always)]
    fn glottis_step(&mut self, lam: f32, c: &Ctx, env: f32, voicing: f32, asp_x: f32, noise: f32) -> f32 {
        self.tiw += c.inv_sr;
        self.total += c.inv_sr as f64;
        if self.tiw > self.wave_len {
            self.tiw -= self.wave_len;
            self.setup_wave(lam);
            if self.tiw > self.wave_len {
                self.tiw = 0.0;
            }
        }
        let t = self.tiw / self.wave_len;
        let lf = if t > self.te {
            (-fast_exp(-self.eps * (t - self.te)) + self.shift) / self.delta
        } else {
            self.e0 * fast_exp(self.alpha * t) * fast_sin(self.omega * t)
        };
        let intensity = env * voicing;
        let voiced = if t < 0.5 {
            let u = 2.0 * t;
            0.1 + 0.8 * u * (1.0 - u)
        } else {
            0.1
        };
        let tz = self.tense_ui * intensity;
        self.noise_mod = tz * voiced + (1.0 - tz) * 0.3;
        let asp = env
            * self.vel_amp
            * noise
            * (self.asp_tense * c.breath2 * self.noise_mod * self.asp_wob + asp_x * 0.25);
        lf * intensity * self.loudness * self.vel_amp + asp
    }

    fn glottis_control(&mut self, p: &Params, dt: f32, poly: bool) {
        let detune = self.offset * p.detune * 0.01;
        let target = self.key as f32 + p.transpose + detune;
        if !poly && p.glide > 1.0 {
            let k = 1.0 - (-dt / (p.glide * 0.001 * 0.3)).exp();
            self.semis += (target - self.semis) * k;
        } else {
            self.semis = target;
        }
        self.vib_phase += dt * p.vib_rate;
        if self.vib_phase >= 1.0 {
            self.vib_phase -= 1.0;
        }
        let w = p.wobble;
        let t = self.total;
        let sd = self.seed;
        let vib_frac = (p.vib_depth * (core::f32::consts::LN_2 / 1200.0)).exp() - 1.0;
        let mut vib = vib_frac * (2.0 * PI * self.vib_phase).sin();
        if w > 0.0 {
            vib += w * (0.012 * noise1(t * 4.07, sd) + 0.025 * noise1(t * 2.15, sd + 1))
                + w * w * 0.03 * noise1(t * 0.98, sd + 2);
        }
        let freq = 440.0 * ((self.semis - 69.0) * (core::f32::consts::LN_2 / 12.0)).exp();
        self.old_freq = self.new_freq;
        self.new_freq = (freq * (1.0 + vib)).max(20.0).min(5000.0);

        self.tense_ui = clamp01(p.tense + p.vel_sens * 0.3 * (self.vel - 0.6));
        self.asp_tense = 1.0 - self.tense_ui.sqrt();
        self.old_tense = self.new_tense;
        self.new_tense =
            self.tense_ui + 0.1 * noise1(t * 0.46, sd + 4) + 0.05 * noise1(t * 0.36, sd + 5);
        self.loudness = self.tense_ui.powf(0.25);
        self.vel_amp = 1.0 - p.vel_sens + p.vel_sens * self.vel;
        self.asp_wob = 0.2 + 0.02 * noise1(t * 1.99, sd + 6);

        let pan = (self.offset * p.spread).max(-1.0).min(1.0);
        self.gl = (1.0 - pan).min(1.0) * self.cgain;
        self.gr = (1.0 + pan).min(1.0) * self.cgain;
    }

    // --- tract shape -------------------------------------------------------

    fn touch(&mut self, idx_pt: f32, raw: f32, width_pt: f32) {
        let d = (raw - 0.3).max(0.0);
        if d >= 3.0 {
            return;
        }
        let w_pt = if width_pt > 0.0 {
            width_pt
        } else if idx_pt < 25.0 {
            10.0
        } else if idx_pt >= 32.0 {
            5.0
        } else {
            10.0 - 5.0 * (idx_pt - 25.0) / 7.0
        };
        let s = self.scale;
        let index = idx_pt * s;
        let width = w_pt * s;
        let n = self.n as i32;
        if index < 2.0 * s || index >= n as f32 {
            return;
        }
        let ii = index.round() as i32;
        let lo = -(width.ceil() as i32) - 1;
        let hi = (width + 1.0).ceil() as i32;
        for k in lo..hi {
            if (k as f32) >= width + 1.0 {
                break;
            }
            let j = ii + k;
            if j < 0 || j >= n {
                continue;
            }
            let ju = j as usize;
            let relpos = (j as f32 - index).abs() - 0.5;
            let shrink = if relpos <= 0.0 {
                0.0
            } else if relpos > width {
                1.0
            } else {
                0.5 * (1.0 - (PI * relpos / width).cos())
            };
            if d < self.target[ju] {
                self.target[ju] = d + (self.target[ju] - d) * shrink;
            }
        }
    }

    fn shape(&mut self, art: &Art, onset: f32) {
        let n = self.n;
        let s = self.scale;
        for i in 0..n {
            let fi = i as f32;
            self.target[i] = if fi < 7.0 * s - 0.5 {
                0.6
            } else if fi < 12.0 * s {
                1.1
            } else {
                1.5
            };
        }
        let blade = 10.0 * s;
        let tip = 32.0 * s;
        let lip = 39.0 * s;
        let bi = blade.round() as usize;
        let li = (lip.round() as usize).min(n);
        let ti = art.ti * s;
        let fixed = 2.0 + (art.td - 2.0) / 1.5;
        let amp = 1.5 - fixed + 1.7;
        for i in bi..li {
            let t = 1.1 * PI * (ti - i as f32) / (tip - blade);
            let mut curve = amp * t.cos();
            if i == bi || i + 2 == li {
                curve *= 0.94;
            }
            if i + 1 == li {
                curve *= 0.8;
            }
            self.target[i] = 1.5 - curve;
        }
        if art.cd < 3.0 && art.ci >= 0.0 {
            self.touch(art.ci, art.cd, 0.0);
        }
        if art.lip > 0.0 {
            self.touch(41.5, 1.5 * (1.0 - art.lip) + 0.3, 2.5);
        }
        if onset >= 0.0 {
            self.touch(onset, 0.0, if onset > 39.0 { 2.5 } else { 0.0 });
        }
    }

    fn add_transient(&mut self, pos: usize) {
        if self.env < 0.01 || pos >= self.n {
            return;
        }
        // Bursts released deep in the tract resonate much louder than labial ones.
        let pos_pt = pos as f32 / self.scale;
        let strength = 0.25 * self.vel_amp * clamp01((pos_pt - 14.0) / 22.0).max(0.35);
        if let Some(t) = self.trans.iter_mut().find(|t| !t.on) {
            *t = Transient { pos, steps: 0, a: strength, on: true };
        }
    }

    fn reshape(&mut self, dt: f32, speed: f32, velum_target: f32) {
        let amount = dt * speed;
        let n = self.n;
        let ns = self.nose_start as f32;
        let tip = 32.0 * self.scale;
        let mut new_last = -1i32;
        for i in 0..n {
            let d = self.diam[i];
            if d <= 0.0 {
                new_last = i as i32;
            }
            let fi = i as f32;
            let slow = if fi < ns {
                0.6
            } else if fi >= tip {
                1.0
            } else {
                0.6 + 0.4 * (fi - ns) / (tip - ns)
            };
            self.diam[i] = move_towards(d, self.target[i], slow * amount, 2.0 * amount);
        }
        if self.last_obstruction > -1
            && new_last == -1
            && self.nose_diam[0] * self.nose_diam[0] < 0.05
        {
            self.add_transient(self.last_obstruction as usize);
        }
        self.last_obstruction = new_last;
        self.nose_diam[0] = move_towards(self.nose_diam[0], velum_target, amount * 0.25, amount * 0.1);
    }

    fn reflections(&mut self) {
        let n = self.n;
        let fresh = self.fresh;
        let mut a_prev = self.diam[0] * self.diam[0];
        for i in 1..n {
            let a = self.diam[i] * self.diam[i];
            let new = if a == 0.0 { 0.999 } else { (a_prev - a) / (a_prev + a) };
            if fresh {
                self.refl[i] = new;
                self.drefl[i] = 0.0;
            } else {
                let old = self.refl[i] + self.drefl[i];
                self.refl[i] = old;
                self.drefl[i] = new - old;
            }
            a_prev = a;
        }
        let ns = self.nose_start;
        let a0 = self.diam[ns] * self.diam[ns];
        let a1 = self.diam[ns + 1] * self.diam[ns + 1];
        let an = self.nose_diam[0] * self.nose_diam[0];
        let sum = (a0 + a1 + an).max(1e-6);
        let nl = (2.0 * a0 - sum) / sum;
        let nr = (2.0 * a1 - sum) / sum;
        let nn = (2.0 * an - sum) / sum;
        if fresh {
            self.refl_left = nl;
            self.refl_right = nr;
            self.refl_nose = nn;
            self.drefl_left = 0.0;
            self.drefl_right = 0.0;
            self.drefl_nose = 0.0;
        } else {
            let ol = self.refl_left + self.drefl_left;
            let or = self.refl_right + self.drefl_right;
            let on = self.refl_nose + self.drefl_nose;
            self.refl_left = ol;
            self.refl_right = or;
            self.refl_nose = on;
            self.drefl_left = nl - ol;
            self.drefl_right = nr - or;
            self.drefl_nose = nn - on;
        }
        let mut ap = an;
        for i in 1..self.nose_len {
            let a = self.nose_diam[i] * self.nose_diam[i];
            self.nose_refl[i] = (ap - a) / (ap + a).max(1e-9);
            ap = a;
        }
    }

    fn add_turb(&mut self, idx_pt: f32, raw: f32, gain: f32) {
        if self.nturb >= MAXTURB {
            return;
        }
        let index = idx_pt * self.scale;
        let fl = index.floor();
        let delta = index - fl;
        let i = fl.max(0.0) as usize;
        if i + 2 >= self.n {
            return;
        }
        let thin = clamp01(8.0 * (0.7 - raw));
        let open = clamp01(30.0 * (raw - 0.3));
        let g = 0.66 * gain * thin * open * 0.5;
        if g <= 0.0 {
            return;
        }
        self.turb[self.nturb] = Turb { i, w0: g * (1.0 - delta), w1: g * delta };
        self.nturb += 1;
    }

    /// Returns (onset touch index or -1, onset velum).
    fn onset_control(&mut self, dt: f32) -> (f32, f32) {
        const HOLD: f32 = 0.045;
        self.ovoice_prev = self.ovoice;
        self.oasp_prev = self.oasp;
        self.ovoice = 1.0;
        self.oasp = 0.0;
        let t = self.onset_t;
        self.onset_t += dt;
        let held = t < HOLD;
        match self.onset_kind {
            1 if held => (41.5, 0.0),
            2 if held => (36.0, 0.0),
            3 if held => (21.0, 0.0),
            4 if held => (41.5, 1.0),
            5 if held => (36.0, 1.0),
            6 => {
                let u = clamp01((t - 0.03) / 0.09);
                self.ovoice = u * u * (3.0 - 2.0 * u);
                self.oasp = clamp01(1.0 - t / 0.16) * 1.6;
                (-1.0, 0.0)
            }
            _ => (-1.0, 0.0),
        }
    }

    fn control(&mut self, art: &Art, p: &Params, dt: f32, base_n: f32, poly: bool, glottis: bool) {
        let want = (base_n * p.size * self.size_mul).round() as usize;
        self.set_n(want);
        let (oidx, ovel) = if glottis { self.onset_control(dt) } else { (-1.0, 0.0) };
        self.shape(art, oidx);
        let velum_t = 0.01 + 0.39 * art.velum.max(ovel);
        let n = self.n;
        if self.fresh {
            self.diam[..n].copy_from_slice(&self.target[..n]);
            self.nose_diam[0] = velum_t;
            self.last_obstruction = -1;
            for i in 0..n {
                if self.diam[i] <= 0.0 {
                    self.last_obstruction = i as i32;
                }
            }
        } else {
            if self.snap {
                for i in 0..n {
                    if self.target[i] < self.diam[i] {
                        self.diam[i] = self.target[i];
                    }
                }
            }
            self.reshape(dt, p.artic, velum_t);
        }
        self.snap = false;
        self.reflections();
        self.fresh = false;

        self.nturb = 0;
        if art.cd < 3.0 && art.ci >= 0.0 && art.cgain > 0.0 {
            self.add_turb(art.ci, art.cd, art.cgain);
        }

        if !glottis {
            return;
        }
        self.glottis_control(p, dt, poly);

        if !self.gate && self.env < 1e-4 {
            self.idle += dt;
            if self.idle > 0.3 {
                self.active = false;
            }
        } else {
            self.idle = 0.0;
        }

        let m = self.nose_len;
        flush_all(&mut self.r[..n]);
        flush_all(&mut self.l[..n]);
        flush_all(&mut self.nose_r[..m]);
        flush_all(&mut self.nose_l[..m]);

        let ok = self.r[0].is_finite()
            && self.l[0].is_finite()
            && self.r[n / 2].is_finite()
            && self.r[n - 1].is_finite()
            && self.nose_r[self.nose_len - 1].is_finite()
            && self.lip_out.is_finite()
            && self.nose_out.is_finite();
        if !ok {
            self.clear_waves();
        }
    }

    // --- audio -------------------------------------------------------------

    #[inline(always)]
    fn tract_step(&mut self, glottal: f32, turb_noise: f32, lam: f32, c: &Ctx) {
        let n = self.n;
        for tr in self.trans.iter_mut() {
            if tr.on && tr.pos < n {
                self.r[tr.pos] += tr.a * 0.5;
                self.l[tr.pos] += tr.a * 0.5;
                tr.a *= c.trans_decay;
                tr.steps += 1;
                if tr.steps > c.trans_steps {
                    tr.on = false;
                }
            }
        }
        if self.nturb > 0 {
            let nz = turb_noise * self.noise_mod;
            for k in 0..self.nturb {
                let tb = self.turb[k];
                if tb.i + 2 < n {
                    self.r[tb.i + 1] += nz * tb.w0;
                    self.l[tb.i + 1] += nz * tb.w0;
                    self.r[tb.i + 2] += nz * tb.w1;
                    self.l[tb.i + 2] += nz * tb.w1;
                }
            }
        }

        let r = &mut self.r[..n];
        let l = &mut self.l[..n];
        let jr = &mut self.jr[..n + 1];
        let jl = &mut self.jl[..n + 1];
        let refl = &self.refl[..n];
        let drefl = &self.drefl[..n];

        jr[0] = l[0] * GLOTTAL_REFL + glottal;
        jl[n] = r[n - 1] * LIP_REFL;
        for i in 1..n {
            let rr = refl[i] + drefl[i] * lam;
            let w = rr * (r[i - 1] + l[i]);
            jr[i] = r[i - 1] - w;
            jl[i] = l[i] + w;
        }

        let i = self.nose_start;
        let nl0 = self.nose_l[0];
        let rr = self.refl_left + self.drefl_left * lam;
        jl[i] = rr * r[i - 1] + (1.0 + rr) * (nl0 + l[i]);
        let rr = self.refl_right + self.drefl_right * lam;
        jr[i] = rr * l[i] + (1.0 + rr) * (r[i - 1] + nl0);
        let rr = self.refl_nose + self.drefl_nose * lam;
        self.nose_jr[0] = rr * nl0 + (1.0 + rr) * (l[i] + r[i - 1]);

        for i in 0..n {
            r[i] = jr[i] * 0.999;
            l[i] = jl[i + 1] * 0.999;
        }
        self.lip_out = r[n - 1];

        let m = self.nose_len;
        let nr = &mut self.nose_r[..m];
        let nlb = &mut self.nose_l[..m];
        let njr = &mut self.nose_jr[..m + 1];
        let njl = &mut self.nose_jl[..m + 1];
        let nrefl = &self.nose_refl[..m];
        njl[m] = nr[m - 1] * LIP_REFL;
        for i in 1..m {
            let w = nrefl[i] * (nr[i - 1] + nlb[i]);
            njr[i] = nr[i - 1] - w;
            njl[i] = nlb[i] + w;
        }
        for i in 0..m {
            nr[i] = njr[i];
            nlb[i] = njl[i + 1];
        }
        self.nose_out = nr[m - 1];
    }

    fn render(&mut self, c: &Ctx, inp: &[f32], ml: &mut [f32], mr: &mut [f32]) {
        for (k, ((&x, l), r)) in inp.iter().zip(ml.iter_mut()).zip(mr.iter_mut()).enumerate() {
            let lam = c.lam0 + k as f32 * c.dlam;
            let (tgt, coef) = if self.gate { (1.0, c.att) } else { (0.0, c.rel) };
            self.env += (tgt - self.env) * coef;
            let env = self.env;
            let voicing = (c.v0 + (c.v1 - c.v0) * lam)
                * (self.ovoice_prev + (self.ovoice - self.ovoice_prev) * lam);
            let asp_x = c.a0 + (c.a1 - c.a0) * lam + self.oasp_prev + (self.oasp - self.oasp_prev) * lam;
            let w1 = rnd(&mut self.rng);
            let w2 = rnd(&mut self.rng);
            let asp_n = self.asp_bp.tick(w1);
            let fric_n = self.fric_bp.tick(w2) * env * self.vel_amp;
            let g = self.glottis_step(lam, c, env, voicing, asp_x, asp_n) + x * c.input * env;
            let mut out = 0.0;
            for s in 0..c.steps {
                self.tract_step(g, fric_n, lam + s as f32 * c.sub, c);
                out += self.lip_out + self.nose_out;
            }
            out *= c.out_scale;
            *l += out * self.gl;
            *r += out * self.gr;
        }
    }
}

// ---------------------------------------------------------------------------
// Synth
// ---------------------------------------------------------------------------

struct Synth {
    sr: f32,
    inv_sr: f32,
    steps: usize,
    base_n: f32,
    prm: Params,
    ctrl_pos: usize,
    ctrl_count: u32,
    art: Art,
    sv_prev: f32,
    sv: f32,
    sa_prev: f32,
    sa: f32,
    voices: [Voice; NV],
    held: [i32; 32],
    nheld: usize,
    mono_key: i32,
    age: u32,
    last_voice: usize,
    speak: Speak,
    ppq: f64,
    spq: f64,
    playing: bool,
    gain_s: f32,
    gain_k: f32,
    peak_decay: f32,
    amp_decay: f32,
    trans_decay: f32,
    trans_steps: u32,
    dc_xl: f32,
    dc_yl: f32,
    dc_xr: f32,
    dc_yr: f32,
    dc_r: f32,
    mix_l: [f32; CTRL],
    mix_r: [f32; CTRL],
    in_m: [f32; CTRL],
    scope_work: [f32; SCOPE_N],
    scope_pos: usize,
    scope_cap: bool,
    scope_wait: u32,
    scope_dec: u32,
    scope_prev: f32,
    peak: f32,
    buf_tract: [f32; TRACT_BUF_N],
    buf_nose: [f32; NOSE_BUF_N],
    buf_scope: [f32; SCOPE_N],
    buf_info: [f32; INFO_N],
    state_buf: [u8; 2048],
}

static mut SYNTH: Synth = unsafe { core::mem::zeroed() };

#[inline(always)]
fn synth() -> &'static mut Synth {
    unsafe { &mut *core::ptr::addr_of_mut!(SYNTH) }
}

impl Synth {
    fn manual_art(p: &Params) -> Art {
        let h = p.tongue_h;
        let td = 3.5 - 1.45 * h;
        let from = h.powf(0.58) - 0.2 * (h * h - h);
        let out = from * 8.5;
        let ti = 20.5 - out + p.tongue_pos * 2.0 * out;
        let cd = if p.c_amt > 0.0 { 3.3 * (1.0 - p.c_amt) } else { 3.0 };
        Art {
            ti,
            td,
            ci: 4.0 + p.c_pos * 39.0,
            cd,
            cgain: p.fric * 2.0,
            lip: p.lip,
            velum: p.velum,
            voice: 1.0,
            asp: 0.0,
        }
    }

    fn update_art(&mut self, dt: f32) {
        let p = self.prm;
        let a = if p.speak_mode == 0 || self.speak.ntok == 0 {
            self.speak.cur_step = -1;
            self.speak.cur_ph = -1;
            Self::manual_art(&p)
        } else {
            let sp = &mut self.speak;
            let len = match p.speak_mode {
                1 => {
                    let len = 1.0 / p.speak_rate;
                    sp.advance_free(dt, len);
                    len
                }
                2 => {
                    const SPQN: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
                    let q = SPQN[p.speak_div.clamp(0, 5) as usize];
                    let len = ((self.spq / q) as f32 * self.inv_sr).max(0.005);
                    if self.playing {
                        let pos = self.ppq * q;
                        let st = pos.floor();
                        sp.step = (st as i64).rem_euclid(sp.ntok as i64) as usize;
                        sp.t = ((pos - st) as f32) * len;
                    } else {
                        sp.advance_free(dt, len);
                    }
                    len
                }
                _ => {
                    sp.t = (sp.t + dt).min(1000.0);
                    f32::INFINITY
                }
            };
            if sp.step >= sp.ntok {
                sp.step = 0;
            }
            let (ph, ti, td) = sp.select(len);
            sp.cur_step = sp.step as i32;
            sp.cur_ph = ph as i32;
            let q = PH[ph];
            Art {
                ti,
                td,
                ci: q.ci,
                cd: if q.ci < 0.0 { 3.0 } else { q.cd },
                cgain: q.fric * p.fric * 2.0,
                lip: q.lip,
                velum: q.velum,
                voice: q.voice,
                asp: q.asp,
            }
        };
        let k = 1.0 - (-dt / 0.012).exp();
        self.sv_prev = self.sv;
        self.sv = flush(self.sv + (a.voice - self.sv) * k);
        self.sa_prev = self.sa;
        self.sa = flush(self.sa + (a.asp - self.sa) * k);
        self.art = a;
    }

    fn control(&mut self) {
        let dt = CTRL as f32 * self.inv_sr;
        self.update_art(dt);
        let art = self.art;
        let p = self.prm;
        let poly = p.mode == 0;
        let base_n = self.base_n;
        for v in self.voices[..MAXV].iter_mut() {
            if v.active {
                v.control(&art, &p, dt, base_n, poly, true);
            }
        }
        self.voices[GHOST].control(&art, &p, dt, 44.0, poly, false);

        let lv = self.last_voice.min(MAXV - 1);
        let disp = if self.voices[lv].active { lv } else { GHOST };
        if disp != GHOST {
            let dec = self.amp_decay;
            let v = &mut self.voices[disp];
            let (n, m) = (v.n, v.nose_len);
            for ((amp, &r), &l) in v.amp[..n].iter_mut().zip(&v.r[..n]).zip(&v.l[..n]) {
                let a = (r + l).abs();
                *amp = if a > *amp { a } else { flush(*amp * dec) };
            }
            for ((amp, &r), &l) in v.nose_amp[..m].iter_mut().zip(&v.nose_r[..m]).zip(&v.nose_l[..m]) {
                let a = (r + l).abs();
                *amp = if a > *amp { a } else { flush(*amp * dec) };
            }
        }
        self.ctrl_count = self.ctrl_count.wrapping_add(1);
        if self.ctrl_count % 4 == 0 {
            self.publish(disp);
        }
    }

    fn publish(&mut self, disp: usize) {
        let v = &self.voices[disp];
        let live = disp != GHOST;
        self.buf_tract[0] = v.n as f32;
        self.buf_tract[1] = v.nose_start as f32;
        self.buf_tract[2] = v.nose_len as f32;
        self.buf_tract[3] = v.nose_diam[0];
        for i in 0..MAXN {
            let (d, a) = if i < v.n { (v.diam[i], if live { v.amp[i] } else { 0.0 }) } else { (0.0, 0.0) };
            self.buf_tract[4 + i] = d;
            self.buf_tract[4 + MAXN + i] = a;
        }
        for i in 0..MAXNOSE {
            let (d, a) = if i < v.nose_len {
                (v.nose_diam[i], if live { v.nose_amp[i] } else { 0.0 })
            } else {
                (0.0, 0.0)
            };
            self.buf_nose[i] = d;
            self.buf_nose[MAXNOSE + i] = a;
        }
        let active = self.voices[..MAXV].iter().filter(|v| v.active).count();
        let info = &mut self.buf_info;
        info[0] = active as f32;
        info[1] = self.speak.cur_step as f32;
        info[2] = self.speak.cur_ph as f32;
        info[3] = self.sv;
        info[4] = if live { 440.0 * ((v.semis - 69.0) / 12.0 * core::f32::consts::LN_2).exp() } else { 0.0 };
        info[5] = self.peak;
        info[6] = self.art.ti;
        info[7] = self.art.td;
        info[8] = self.art.ci;
        info[9] = self.art.cd;
        info[10] = self.art.lip;
        info[11] = self.art.velum;
        info[12] = self.speak.ntok as f32;
        info[13] = if live { v.env } else { 0.0 };
        info[14] = self.sr;
        info[15] = 1.0;
    }

    fn render(&mut self, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
        let len = ol.len();
        let p = self.prm;
        self.mix_l[..len].fill(0.0);
        self.mix_r[..len].fill(0.0);
        for ((m, &l), &r) in self.in_m[..len].iter_mut().zip(il).zip(ir) {
            *m = (l + r) * 0.5;
        }
        let steps = self.steps;
        let sr = self.sr;
        let ctx = Ctx {
            inv_sr: self.inv_sr,
            steps,
            lam0: self.ctrl_pos as f32 / CTRL as f32,
            dlam: 1.0 / CTRL as f32,
            sub: 1.0 / (CTRL * steps) as f32,
            v0: self.sv_prev,
            v1: self.sv,
            a0: self.sa_prev,
            a1: self.sa,
            breath2: p.breath * 2.0,
            input: p.input * 2.0,
            att: 1.0 - (-1.0 / (sr * p.attack * 0.001 * 0.25)).exp(),
            rel: 1.0 - (-1.0 / (sr * p.release * 0.001 * 0.25)).exp(),
            trans_decay: self.trans_decay,
            trans_steps: self.trans_steps,
            out_scale: 0.25 / steps as f32,
        };
        let inp = &self.in_m[..len];
        let ml = &mut self.mix_l[..len];
        let mr = &mut self.mix_r[..len];
        for v in self.voices[..MAXV].iter_mut() {
            if v.active {
                v.render(&ctx, inp, ml, mr);
            }
        }

        let g_target = gain_target(&p);
        let (dcr, gk, pk) = (self.dc_r, self.gain_k, self.peak_decay);
        let mix = self.mix_l[..len].iter().zip(&self.mix_r[..len]);
        for ((&ml, &mr), (ol, or)) in mix.zip(ol.iter_mut().zip(or.iter_mut())) {
            self.gain_s += (g_target - self.gain_s) * gk;
            let xl = ml * self.gain_s;
            let xr = mr * self.gain_s;
            let yl = xl - self.dc_xl + dcr * self.dc_yl;
            let yr = xr - self.dc_xr + dcr * self.dc_yr;
            self.dc_xl = xl;
            self.dc_xr = xr;
            self.dc_yl = if yl.is_finite() { yl } else { 0.0 };
            self.dc_yr = if yr.is_finite() { yr } else { 0.0 };
            let sl = soft_clip(self.dc_yl);
            let sr_ = soft_clip(self.dc_yr);
            *ol = sl;
            *or = sr_;

            let m = 0.5 * (sl + sr_);
            let a = m.abs();
            self.peak = if a > self.peak { a } else { self.peak * pk };
            self.scope_dec += 1;
            if self.scope_dec >= 2 {
                self.scope_dec = 0;
                if self.scope_cap {
                    self.scope_work[self.scope_pos] = m;
                    self.scope_pos += 1;
                    if self.scope_pos >= SCOPE_N {
                        self.buf_scope = self.scope_work;
                        self.scope_cap = false;
                        self.scope_wait = 0;
                    }
                } else {
                    self.scope_wait += 1;
                    if (self.scope_prev <= 0.0 && m > 0.0) || self.scope_wait > 8192 {
                        self.scope_cap = true;
                        self.scope_pos = 0;
                    }
                }
                self.scope_prev = m;
            }
        }
        // A sub-block is at most 64 samples, far too short for these to decay from FLUSH into denormals.
        self.dc_yl = flush(self.dc_yl);
        self.dc_yr = flush(self.dc_yr);
        self.dc_xl = flush(self.dc_xl);
        self.dc_xr = flush(self.dc_xr);
        self.peak = flush(self.peak);
    }

    // --- notes -------------------------------------------------------------

    fn alloc(&self) -> usize {
        if let Some(i) = self.voices[..MAXV].iter().position(|v| !v.active) {
            return i;
        }
        let mut best = usize::MAX;
        let mut best_env = f32::MAX;
        for (i, v) in self.voices[..MAXV].iter().enumerate() {
            if !v.gate && v.env < best_env {
                best = i;
                best_env = v.env;
            }
        }
        if best != usize::MAX {
            return best;
        }
        let mut oldest = 0;
        for (i, v) in self.voices[..MAXV].iter().enumerate() {
            if v.age < self.voices[oldest].age {
                oldest = i;
            }
        }
        oldest
    }

    fn start_voice(&mut self, idx: usize, key: i32, vel: f32, j: usize, c: usize, retrigger: bool) {
        self.age = self.age.wrapping_add(1);
        let age = self.age;
        let p = self.prm;
        let art = self.art;
        let base_n = self.base_n;
        let poly = p.mode == 0;
        let v = &mut self.voices[idx];
        let was_active = v.active;
        let offset = if c > 1 { 2.0 * j as f32 / (c - 1) as f32 - 1.0 } else { 0.0 };
        const SIZE_VAR: [f32; 4] = [0.0, 0.035, -0.03, 0.02];
        v.key = key;
        v.gate = true;
        v.vel = vel;
        v.age = age;
        v.idle = 0.0;
        v.offset = offset;
        v.size_mul = if c > 1 { 1.0 + SIZE_VAR[j & 3] } else { 1.0 };
        v.cgain = 1.0 / (c as f32).sqrt();
        if retrigger || !was_active {
            v.onset_kind = p.onset;
            v.onset_t = 0.0;
            v.snap = was_active;
        }
        if !was_active {
            v.seed = v.seed.wrapping_add(age.wrapping_mul(7919));
            v.active = true;
            v.clear_waves();
            v.fresh = true;
            v.env = 0.0;
            v.tiw = 0.0;
            v.total = (v.seed % 977) as f64 * 1.37;
            v.vib_phase = (v.seed % 1000) as f32 * 0.001;
            v.semis = key as f32 + p.transpose + offset * p.detune * 0.01;
            let f = 440.0 * ((v.semis - 69.0) / 12.0 * core::f32::consts::LN_2).exp();
            v.old_freq = f;
            v.new_freq = f;
            v.tense_ui = p.tense;
            v.old_tense = p.tense;
            v.new_tense = p.tense;
            v.setup_wave(1.0);
            v.control(&art, &p, 0.0, base_n, poly, true);
        }
        self.last_voice = idx;
    }

    fn note_on(&mut self, key: i32, vel: f32) {
        self.prm = Params::read();
        let p = self.prm;
        let was_empty = self.nheld == 0;
        self.held_remove(key);
        if self.nheld < self.held.len() {
            self.held[self.nheld] = key;
            self.nheld += 1;
        }
        if p.speak_mode != 0 && self.speak.ntok > 0 {
            let sp = &mut self.speak;
            match p.speak_mode {
                1 if was_empty => {
                    sp.step = 0;
                    sp.t = 0.0;
                }
                3 => {
                    sp.step = if sp.started { (sp.step + 1) % sp.ntok } else { 0 };
                    sp.started = true;
                    sp.t = 0.0;
                }
                _ => {}
            }
            self.update_art(0.0);
        }

        let c = p.choir.clamp(1, 4) as usize;
        if p.mode == 0 {
            for j in 0..c {
                let idx = self.alloc();
                self.start_voice(idx, key, vel, j, c, true);
            }
        } else {
            let gated = self.voices[..c].iter().any(|v| v.active && v.gate);
            let legato = p.mode == 2 && gated;
            for vi in c..MAXV {
                self.voices[vi].gate = false;
            }
            for j in 0..c {
                self.start_voice(j, key, vel, j, c, !legato);
            }
            self.mono_key = key;
        }
    }

    fn note_off(&mut self, key: i32) {
        self.held_remove(key);
        let p = self.prm;
        // Voices left over from another mode release by key, like poly voices.
        if p.mode == 0 || self.mono_key != key {
            for v in self.voices[..MAXV].iter_mut() {
                if v.gate && v.key == key {
                    v.gate = false;
                }
            }
        } else {
            if self.nheld > 0 {
                let top = self.held[self.nheld - 1];
                self.mono_key = top;
                for v in self.voices[..MAXV].iter_mut() {
                    if v.gate {
                        v.key = top;
                    }
                }
            } else {
                self.mono_key = -1;
                for v in self.voices[..MAXV].iter_mut() {
                    v.gate = false;
                }
            }
        }
    }

    fn held_remove(&mut self, key: i32) {
        let mut w = 0;
        for r in 0..self.nheld {
            if self.held[r] != key {
                self.held[w] = self.held[r];
                w += 1;
            }
        }
        self.nheld = w;
    }
}

fn gain_target(p: &Params) -> f32 {
    MASTER * (p.gain * (core::f32::consts::LN_10 / 20.0)).exp()
}

fn voice_seed(i: usize) -> u32 {
    0x1234_5678u32.wrapping_add(i as u32 * 0x9E37_79B9)
}

#[inline(always)]
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.7 {
        x
    } else {
        let y = 0.7 + 0.3 * ((a - 0.7) / 0.3).tanh();
        if x < 0.0 {
            -y
        } else {
            y
        }
    }
}

// ---------------------------------------------------------------------------
// Exports
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn getAbiVersion() -> i32 {
    1
}

#[no_mangle]
pub extern "C" fn getNumParams() -> i32 {
    NUM_PARAMS
}

#[no_mangle]
pub extern "C" fn init(sample_rate: f32) {
    let sy = synth();
    let sr = if sample_rate.is_finite() && sample_rate >= 4000.0 { sample_rate } else { 48000.0 };
    sy.sr = sr;
    sy.inv_sr = 1.0 / sr;
    sy.steps = ((96000.0 / sr).round() as usize).clamp(1, 8);
    sy.base_n = 44.0 * (sy.steps as f32 * sr) / 96000.0;
    sy.prm = Params::read();
    for (i, v) in sy.voices.iter_mut().enumerate() {
        v.init(voice_seed(i), sr);
    }
    sy.voices[GHOST].vel = 1.0;
    sy.dc_r = 1.0 - 2.0 * PI * 10.0 / sr;
    // Per-sample (and per-control-step) rates tuned at 48 kHz.
    let r48 = 48000.0 / sr;
    sy.gain_k = 1.0 - 0.998f32.powf(r48);
    sy.peak_decay = 0.99995f32.powf(r48);
    sy.amp_decay = 0.93f32.powf(r48);
    let inv_tract_rate = 1.0 / (sr * sy.steps as f32);
    sy.trans_decay = (-138.629_44 * inv_tract_rate).exp(); // 2^(-200 t)
    sy.trans_steps = (0.2 / inv_tract_rate) as u32;
    sy.gain_s = gain_target(&sy.prm);
    sy.sv = 1.0;
    sy.sv_prev = 1.0;
    sy.mono_key = -1;
    sy.spq = sr as f64 * 0.5;
    sy.speak.last_ti = 12.9;
    sy.speak.last_td = 2.43;
    sy.speak.parse(DEFAULT_SEQ);
    sy.art = Synth::manual_art(&sy.prm);
    unsafe {
        hostExposeBuffer(b"tract".as_ptr(), 5, sy.buf_tract.as_ptr(), TRACT_BUF_N as i32);
        hostExposeBuffer(b"nose".as_ptr(), 4, sy.buf_nose.as_ptr(), NOSE_BUF_N as i32);
        hostExposeBuffer(b"scope".as_ptr(), 5, sy.buf_scope.as_ptr(), SCOPE_N as i32);
        hostExposeBuffer(b"info".as_ptr(), 4, sy.buf_info.as_ptr(), INFO_N as i32);
    }
}

#[no_mangle]
pub extern "C" fn process(in_l: i32, in_r: i32, out_l: i32, out_r: i32, frames: i32) {
    let sy = synth();
    let frames = frames.clamp(0, 4096) as usize;
    if frames == 0 {
        return;
    }
    let (il, ir, ol, or) = unsafe {
        (
            core::slice::from_raw_parts(in_l as usize as *const f32, frames),
            core::slice::from_raw_parts(in_r as usize as *const f32, frames),
            core::slice::from_raw_parts_mut(out_l as usize as *mut f32, frames),
            core::slice::from_raw_parts_mut(out_r as usize as *mut f32, frames),
        )
    };
    sy.prm = Params::read();
    let (ppq0, spq, playing) = unsafe {
        let spq = core::ptr::read_volatile(66072 as *const f64);
        let ppq = core::ptr::read_volatile(66056 as *const f64);
        let playing = core::ptr::read_volatile(66104 as *const i32) != 0;
        (ppq, spq, playing)
    };
    sy.spq = if spq.is_finite() && spq > 1.0 { spq } else { sy.sr as f64 * 0.5 };
    sy.playing = playing && ppq0.is_finite();

    let mut done = 0;
    while done < frames {
        if sy.ctrl_pos == 0 {
            sy.ppq = if sy.playing { ppq0 + done as f64 / sy.spq } else { 0.0 };
            sy.control();
        }
        let len = (CTRL - sy.ctrl_pos).min(frames - done);
        sy.render(
            &il[done..done + len],
            &ir[done..done + len],
            &mut ol[done..done + len],
            &mut or[done..done + len],
        );
        done += len;
        sy.ctrl_pos = (sy.ctrl_pos + len) % CTRL;
    }
}

#[no_mangle]
pub extern "C" fn reset() {
    let sy = synth();
    for (i, v) in sy.voices[..MAXV].iter_mut().enumerate() {
        v.active = false;
        v.gate = false;
        v.env = 0.0;
        v.clear_waves();
        v.reseed(voice_seed(i));
    }
    sy.age = 0;
    sy.ctrl_pos = 0;
    sy.nheld = 0;
    sy.mono_key = -1;
    sy.speak.step = 0;
    sy.speak.t = 0.0;
    sy.speak.started = false;
    sy.speak.last_ti = 12.9;
    sy.speak.last_td = 2.43;
    sy.sv = 1.0;
    sy.sv_prev = 1.0;
    sy.sa = 0.0;
    sy.sa_prev = 0.0;
    sy.gain_s = gain_target(&sy.prm);
    sy.dc_xl = 0.0;
    sy.dc_yl = 0.0;
    sy.dc_xr = 0.0;
    sy.dc_yr = 0.0;
    sy.peak = 0.0;
}

#[no_mangle]
pub extern "C" fn noteOn(key: i32, velocity: i32) {
    let key = key.clamp(0, 127);
    let vel = velocity.clamp(1, 127) as f32 / 127.0;
    synth().note_on(key, vel);
}

#[no_mangle]
pub extern "C" fn noteOff(key: i32) {
    synth().note_off(key.clamp(0, 127));
}

#[no_mangle]
pub extern "C" fn onStateChanged() {
    let sy = synth();
    let key = b"seq";
    let cap = sy.state_buf.len() as i32;
    let n = unsafe { getStateString(key.as_ptr(), key.len() as i32, sy.state_buf.as_mut_ptr(), cap) };
    if n < 0 {
        sy.speak.parse(DEFAULT_SEQ);
    } else {
        let n = (n as usize).min(sy.state_buf.len());
        sy.speak.parse(&sy.state_buf[..n]);
    }
}
