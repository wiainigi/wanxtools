//! 中文神经语音：lvdou-tts（绿豆 TTS）89 KB 模型，纯 Rust 离线推理。
//!
//! - 模型 `lvdou-89kb.lvd` 随 exe 内嵌（约 87 KiB），不需要系统语音包与额外运行库；
//! - 实现与上游单文件 `src/lvdou.cpp` 一一对应：算术编码权重加载、拼音解析、
//!   编码器/音高/声码器网络、1024 点 FFT 与脉冲+噪声合成器；
//! - 输入为带声调的拼音串（由 `g2p` 模块把汉字转成拼音），输出 24 kHz float32 波形，
//!   再由 `tts` 模块转成 16 位 PCM 播放；
//! - 权重基于标贝 BZNSYP 语料训练，仅限非商业用途，详见 `assets/lvdou/NOTICE.txt`。

use std::f64::consts::PI;

/// 随发布包内嵌的 lvdou-tts 权重（89,163 字节）。
const MODEL_BYTES: &[u8] = include_bytes!("../assets/lvdou/lvdou-89kb.lvd");

/// 权重来源与非商业授权声明（保留在只读数据段中）。
#[allow(dead_code)]
const WEIGHTS_NOTICE: &str = include_str!("../assets/lvdou/NOTICE.txt");

pub const SAMPLE_RATE: u32 = 24_000;

const HOP: usize = 256;
const SUB: usize = 128;
const WIN: usize = 512;
const N: usize = 1024;
const BINS: usize = N / 2 + 1;
const VOCAB: usize = 67;
const NBRK: usize = 6;
const NTONE: usize = 6;

const ID_BOS: i32 = 1;
const ID_EOS: i32 = 2;
const ID_PAU: i32 = 5;
const ID_Q: i32 = 6;
const ID_EX: i32 = 7;
const ID_ER: i32 = 35;

// ---------------------------------------------------------------------------
// 算术编码解码
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Bit {
    p: u16,
    n: u16,
}

impl Default for Bit {
    fn default() -> Self {
        Self { p: 32768, n: 0 }
    }
}

struct Dec<'a> {
    b: &'a [u8],
    pos: usize,
    range: u32,
    code: u32,
}

impl<'a> Dec<'a> {
    fn new(b: &'a [u8]) -> Self {
        let mut d = Self { b, pos: 0, range: u32::MAX, code: 0 };
        for _ in 0..4 {
            d.code = (d.code << 8) | d.next();
        }
        d
    }

    fn next(&mut self) -> u32 {
        if self.pos < self.b.len() {
            let v = self.b[self.pos] as u32;
            self.pos += 1;
            v
        } else {
            0
        }
    }

    /// 以固定概率 p0（1/65536）解码一个比特。
    fn bit_fixed(&mut self, p0: u32) -> i32 {
        let bound = (self.range >> 16).wrapping_mul(p0);
        let r = if self.code < bound {
            self.range = bound;
            0
        } else {
            self.code -= bound;
            self.range -= bound;
            1
        };
        while self.range < (1u32 << 24) {
            self.range <<= 8;
            self.code = (self.code << 8) | self.next();
        }
        r
    }

    /// 自适应二进制算术解码（概率按指数滑动更新）。
    fn bit(&mut self, c: &mut Bit) -> i32 {
        let r = self.bit_fixed(c.p as u32);
        let mut p = c.p as i32;
        let d = c.n as i32 + 2;
        p += if r != 0 { -(p / d) } else { (65536 - p) / d };
        c.p = p.clamp(64, 65472) as u16;
        if c.n < 254 {
            c.n += 1;
        }
        r
    }
}

struct IntCoder {
    z: Bit,
    s: Bit,
    u: [Bit; 16],
}

impl IntCoder {
    fn new() -> Self {
        Self { z: Bit::default(), s: Bit::default(), u: [Bit::default(); 16] }
    }

    fn get(&mut self, d: &mut Dec, q: i32) -> i32 {
        if d.bit(&mut self.z) == 0 {
            return 0;
        }
        let neg = d.bit(&mut self.s) != 0;
        let mut m = 1i32;
        if q <= 15 {
            while m < q && d.bit(&mut self.u[m as usize]) != 0 {
                m += 1;
            }
        } else {
            let mut k = 0;
            while k < 8 && d.bit(&mut self.u[k as usize]) != 0 {
                k += 1;
            }
            for _ in 0..k {
                m = (m << 1) | d.bit_fixed(32768);
            }
        }
        if neg { -m } else { m }
    }
}

#[derive(Clone, Copy)]
struct BlockSlice {
    dw: usize,
    w1: usize,
    w2: usize,
    g: usize,
    b: usize,
    b1: usize,
    d: usize,
    h: usize,
    k: usize,
}

struct Model {
    d: usize,
    h: usize,
    enc: usize,
    pit: usize,
    dec: usize,
    dp: usize,
    kh: usize,
    kn: usize,
    kp: usize,
    ke: usize,
    kd: usize,
    w: Vec<f32>,
    e_ph: usize,
    e_tone: usize,
    e_brk: usize,
    e_prev: usize,
    dur_w: usize,
    dur_b: usize,
    p_in: usize,
    p_pos: usize,
    p_out: usize,
    p_b: usize,
    d_pos: usize,
    out_w: usize,
    out_b: usize,
    phase: usize,
    nmod: usize,
    blocks: Vec<BlockSlice>,
}

impl Model {
    fn tensor(w: &mut Vec<f32>, dc: &mut Dec, rows: usize, cols: usize, bits: u32) -> usize {
        let start = w.len();
        w.resize(start + rows * cols, 0.0);
        let q = (1 << (bits - 1)) as i32 - 1;
        let mut ci = IntCoder::new();
        let mut cs = IntCoder::new();
        let mut e = -40i32;
        for r in 0..rows {
            e += cs.get(dc, 255);
            let st = ((e as f64) * 0.125 * std::f64::consts::LN_2).exp() as f32;
            for c in 0..cols {
                w[start + r * cols + c] = st * (ci.get(dc, q) as f32);
            }
        }
        start
    }

    fn load(b: &[u8]) -> Result<Self, String> {
        if b.len() < 24 || &b[0..4] != b"LVD2" {
            return Err("lvdou 模型文件头无效".into());
        }
        let d = b[4] as usize;
        let h = b[5] as usize;
        let enc = b[6] as usize;
        let pit = b[7] as usize;
        let dec = b[8] as usize;
        let dp = b[9] as usize;
        let kh = b[10] as usize;
        let kn = b[11] as usize;
        let kp = b[12] as usize;
        let ke = b[13] as usize;
        let kd = b[14] as usize;
        let bits = b[15] as u32;
        let nb = enc + pit + dec;
        if nb > 32 || d == 0 || h == 0 || bits == 0 || bits > 16 {
            return Err("lvdou 模型结构参数无效".into());
        }
        let mx = |x: u32| x.max(bits);
        let mut dc = Dec::new(&b[16..]);
        let mut w: Vec<f32> = Vec::with_capacity(170_000);

        let e_ph = Self::tensor(&mut w, &mut dc, VOCAB, d, mx(5));
        let e_tone = Self::tensor(&mut w, &mut dc, NTONE, d, mx(6));
        let e_brk = Self::tensor(&mut w, &mut dc, NBRK, d, mx(6));
        let e_prev = Self::tensor(&mut w, &mut dc, NBRK, d, mx(6));
        let dur_w = Self::tensor(&mut w, &mut dc, 1, d, mx(8));
        let dur_b = Self::tensor(&mut w, &mut dc, 1, 1, 8);
        let p_in = Self::tensor(&mut w, &mut dc, dp, d, bits);
        let p_pos = Self::tensor(&mut w, &mut dc, dp, 4, mx(6));
        let p_out = Self::tensor(&mut w, &mut dc, 1, dp, mx(8));
        let p_b = Self::tensor(&mut w, &mut dc, 1, 1, 8);
        let d_pos = Self::tensor(&mut w, &mut dc, d, 5, mx(6));
        let out_w = Self::tensor(&mut w, &mut dc, kh + kn + kp, d, mx(6));
        let out_b = Self::tensor(&mut w, &mut dc, 1, kh + kn + kp, 8);

        let mut blocks = Vec::with_capacity(nb);
        for i in 0..nb {
            let p = i >= enc && i < enc + pit;
            let bd = if p { dp } else { d };
            let bh = if p { 2 * dp } else { h };
            let k = if i < enc { ke } else { kd };
            let dw = Self::tensor(&mut w, &mut dc, bd, k, mx(5));
            let w1 = Self::tensor(&mut w, &mut dc, bh, bd, bits);
            let w2 = Self::tensor(&mut w, &mut dc, bd, bh, bits);
            let g = Self::tensor(&mut w, &mut dc, 1, bd, 8);
            let bb = Self::tensor(&mut w, &mut dc, 1, bd, 8);
            let b1 = Self::tensor(&mut w, &mut dc, 1, bh, 8);
            blocks.push(BlockSlice { dw, w1, w2, g, b: bb, b1, d: bd, h: bh, k });
        }
        let phase = Self::tensor(&mut w, &mut dc, 1, 16, 8);
        let nmod = Self::tensor(&mut w, &mut dc, 1, 2, 8);

        Ok(Self {
            d, h, enc, pit, dec, dp, kh, kn, kp, ke, kd, w, e_ph, e_tone, e_brk, e_prev,
            dur_w, dur_b, p_in, p_pos, p_out, p_b, d_pos, out_w, out_b, phase, nmod, blocks,
        })
    }

    #[inline]
    fn dot(&self, a: usize, off: usize, b: &[f32], n: usize) -> f32 {
        // a 为权重起点，off 为相对起点；b 为向量前 n 个元素。
        let w = &self.w[a + off..a + off + n];
        let mut s0 = 0.0f32;
        let mut s1 = 0.0f32;
        let mut s2 = 0.0f32;
        let mut s3 = 0.0f32;
        let mut i = 0;
        while i + 4 <= n {
            s0 += w[i] * b[i];
            s1 += w[i + 1] * b[i + 1];
            s2 += w[i + 2] * b[i + 2];
            s3 += w[i + 3] * b[i + 3];
            i += 4;
        }
        while i < n {
            s0 += w[i] * b[i];
            i += 1;
        }
        s0 + s1 + s2 + s3
    }

    fn run_block(&self, bi: usize, x: &mut [f32], t_len: usize, dil: usize) {
        let blk = self.blocks[bi];
        let bd = blk.d;
        let bh = blk.h;
        let k = blk.k;
        let mut tmp = vec![0f32; t_len * bd];
        let mut hid = vec![0f32; bh];
        for t in 0..t_len {
            let y = &mut tmp[t * bd..(t + 1) * bd];
            for j in 0..k {
                let s = t as isize + (j as isize - (k / 2) as isize) * dil as isize;
                if s < 0 || s >= t_len as isize {
                    continue;
                }
                let xs = &x[s as usize * bd..s as usize * bd + bd];
                for c in 0..bd {
                    y[c] += self.w[blk.dw + c * k + j] * xs[c];
                }
            }
            let mut e = 0.0f64;
            for c in 0..bd {
                e += (y[c] as f64) * (y[c] as f64);
            }
            let n = (1.0 / (e / bd as f64 + 1e-5).sqrt()) as f32;
            for c in 0..bd {
                y[c] = y[c] * n * self.w[blk.g + c] + self.w[blk.b + c];
            }
        }
        for t in 0..t_len {
            let y = &tmp[t * bd..(t + 1) * bd];
            for i in 0..bh {
                let v = self.dot(blk.w1, i * bd, y, bd) + self.w[blk.b1 + i];
                hid[i] = if v > 0.0 { v } else { 0.0 };
            }
            let xo = &mut x[t * bd..(t + 1) * bd];
            for c in 0..bd {
                xo[c] += self.dot(blk.w2, c * bh, &hid, bh);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 拼音解析（与 lvdou.cpp / lvdou/frontend.py 相同约定）
// ---------------------------------------------------------------------------

const SYMS: [&str; VOCAB] = [
    "<pad>", "<bos>", "<eos>", "<sp>", "<unk>", "_", "?", "!", "b", "p", "m", "f", "d", "t",
    "n", "l", "g", "k", "h", "j", "q", "x", "zh", "ch", "sh", "r", "z", "c", "s", "a", "o", "e",
    "i", "u", "v", "er", "ix", "iy", "ai", "ei", "ao", "ou", "ia", "ie", "ua", "uo", "ve", "iao",
    "iou", "uai", "uei", "an", "en", "in", "vn", "ian", "uan", "van", "uen", "ang", "eng", "ing",
    "ong", "iang", "uang", "iong", "ueng",
];

const ZERO: [(&str, &str); 30] = [
    ("yi", "i"), ("yin", "in"), ("ying", "ing"), ("ya", "ia"), ("yo", "uo"), ("ye", "ie"),
    ("yai", "ai"), ("yao", "iao"), ("you", "iou"), ("yan", "ian"), ("yang", "iang"),
    ("yong", "iong"), ("wu", "u"), ("wa", "ua"), ("wo", "uo"), ("wai", "uai"), ("wei", "uei"),
    ("wan", "uan"), ("wen", "uen"), ("wang", "uang"), ("weng", "ueng"), ("yu", "v"), ("yue", "ve"),
    ("yuan", "van"), ("yun", "vn"), ("ng", "eng"), ("hng", "eng"), ("m", "en"), ("n", "en"),
    ("hm", "en"),
];

const NORM: [(&str, &str); 8] = [
    ("iu", "iou"), ("ui", "uei"), ("un", "uen"), ("ue", "ve"), ("io", "uo"), ("ng", "eng"),
    ("m", "en"), ("n", "en"),
];

fn sym_index(s: &str, lo: usize) -> i32 {
    for i in lo..VOCAB {
        if SYMS[i] == s {
            return i as i32;
        }
    }
    -1
}

fn split_pinyin(s: &str, ini: &mut i32, fin: &mut i32) -> bool {
    *ini = -1;
    for &(a, b) in ZERO.iter() {
        if s == a {
            *fin = sym_index(b, 29);
            return true;
        }
    }
    let mut f = s;
    'outer: for pass in [2usize, 1] {
        for i in 8..29 {
            let n = SYMS[i].len();
            if n == pass && s.len() > n && s.starts_with(SYMS[i]) {
                *ini = i as i32;
                f = &s[n..];
                break 'outer;
            }
        }
    }
    let c = if *ini >= 0 { SYMS[*ini as usize].as_bytes()[0] as char } else { '\0' };
    let jqx = c == 'j' || c == 'q' || c == 'x';
    let h2 = *ini >= 0 && SYMS[*ini as usize].len() > 1;
    let mut owned: Option<&'static str> = None;
    if jqx && f.starts_with('u') {
        owned = match f {
            "u" => Some("v"),
            "ue" => Some("ve"),
            "uan" => Some("van"),
            "un" => Some("vn"),
            _ => None,
        };
    }
    let f = if let Some(o) = owned {
        o
    } else if f == "i" && (h2 || c == 'r') {
        "iy"
    } else if f == "i" && matches!(c, 'z' | 'c' | 's') {
        "ix"
    } else {
        let mut g = f;
        for &(a, b) in NORM.iter() {
            if f == a {
                g = b;
                break;
            }
        }
        g
    };
    *fin = sym_index(f, 29);
    *fin >= 0
}

/// 解析带声调拼音串为模型输入序列；失败返回空。
fn parse_pinyin(s: &str) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
    let mut ids = vec![ID_BOS];
    let mut tones = vec![0i32];
    let mut brk = vec![5i32];
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut start = 0usize;
    let mut endp = 0i32;
    let push = |ids: &mut Vec<i32>, tones: &mut Vec<i32>, brk: &mut Vec<i32>, id: i32, t: i32, b: i32| {
        ids.push(id);
        tones.push(t);
        brk.push(b);
    };
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'_' || c == b'?' || c == b'!' || c == b',' || c == b'.' || c == b';' {
            endp = match c {
                b'?' => ID_Q,
                b'!' => ID_EX,
                _ => 0,
            };
            i += 1;
            let n = ids.len();
            if ids[n - 1] != ID_BOS && ids[n - 1] != ID_PAU {
                for k in start..n {
                    brk[k] = 3;
                }
                push(&mut ids, &mut tones, &mut brk, ID_PAU, 0, 3);
            }
            continue;
        }
        let mut b: Vec<u8> = Vec::with_capacity(12);
        loop {
            if i >= bytes.len() {
                break;
            }
            let mut ch = bytes[i];
            if ch.is_ascii_uppercase() {
                ch += 32;
            }
            if ch == 0xC3 && i + 1 < bytes.len() && (bytes[i + 1] == 0xBC || bytes[i + 1] == 0x9C) {
                i += 1;
                ch = b'v';
            }
            if ch == b':' && !b.is_empty() && *b.last().unwrap() == b'u' {
                *b.last_mut().unwrap() = b'v';
                i += 1;
                continue;
            }
            if !ch.is_ascii_lowercase() {
                break;
            }
            if b.len() < 11 {
                b.push(ch);
            }
            i += 1;
        }
        if b.is_empty() {
            i += 1;
            continue;
        }
        let tone = if i < bytes.len() && (b'1'..=b'5').contains(&bytes[i]) {
            let t = (bytes[i] - b'0') as i32;
            i += 1;
            t
        } else {
            5
        };
        let er = b.len() > 2 && *b.last().unwrap() == b'r';
        if er {
            b.pop();
        }
        let bs = String::from_utf8_lossy(&b);
        let mut ini = -1;
        let mut fin = -1;
        if !split_pinyin(&bs, &mut ini, &mut fin) {
            continue;
        }
        endp = 0;
        start = ids.len();
        if ini >= 0 {
            push(&mut ids, &mut tones, &mut brk, ini, tone, 5);
        }
        push(&mut ids, &mut tones, &mut brk, fin, tone, 5);
        if er {
            push(&mut ids, &mut tones, &mut brk, ID_ER, 5, 5);
        }
    }
    if ids.len() < 2 {
        return (vec![], vec![], vec![]);
    }
    if *ids.last().unwrap() == ID_PAU {
        ids.pop();
        tones.pop();
        brk.pop();
    }
    let n = ids.len();
    for k in start..n {
        brk[k] = 4;
    }
    if endp != 0 {
        push(&mut ids, &mut tones, &mut brk, endp, 0, 4);
    }
    push(&mut ids, &mut tones, &mut brk, ID_EOS, 0, 4);
    (ids, tones, brk)
}

// ---------------------------------------------------------------------------
// FFT / 噪声 / 声码器
// ---------------------------------------------------------------------------

struct Fft {
    c: [f32; N / 2],
    s: [f32; N / 2],
    rev: [u16; N],
}

impl Fft {
    fn new() -> Self {
        let mut f = Self { c: [0.0; N / 2], s: [0.0; N / 2], rev: [0; N] };
        for i in 0..N / 2 {
            f.c[i] = (2.0 * PI * i as f64 / N as f64).cos() as f32;
            f.s[i] = -(2.0 * PI * i as f64 / N as f64).sin() as f32;
        }
        for i in 0..N {
            let mut r = 0usize;
            for b in 0..10 {
                r |= ((i >> b) & 1) << (9 - b);
            }
            f.rev[i] = r as u16;
        }
        f
    }

    fn run(&self, re: &mut [f32; N], im: &mut [f32; N]) {
        for i in 0..N {
            let j = self.rev[i] as usize;
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 1usize;
        let mut st = N / 2;
        while len < N {
            for i in (0..N).step_by(2 * len) {
                for k in 0..len {
                    let wr = self.c[k * st];
                    let wi = self.s[k * st];
                    let a = i + k;
                    let b = a + len;
                    let xr = re[b] * wr - im[b] * wi;
                    let xi = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - xr;
                    im[b] = im[a] - xi;
                    re[a] += xr;
                    im[a] += xi;
                }
            }
            len <<= 1;
            st >>= 1;
        }
    }
}

struct Rng {
    x: u32,
    spare: f32,
    has: bool,
}

impl Rng {
    fn new(seed: u32) -> Self {
        Self { x: seed, spare: 0.0, has: false }
    }

    fn u(&mut self) -> f64 {
        self.x ^= self.x << 13;
        self.x ^= self.x >> 17;
        self.x ^= self.x << 5;
        (self.x as f64 + 0.5) / 4294967296.0
    }

    fn gauss(&mut self) -> f32 {
        if self.has {
            self.has = false;
            return self.spare;
        }
        let r = (-2.0 * self.u().ln()).sqrt();
        let a = 2.0 * PI * self.u();
        self.spare = (r * a.sin()) as f32;
        self.has = true;
        (r * a.cos()) as f32
    }
}

fn interp_table(k: usize) -> (Vec<usize>, Vec<f32>) {
    let top = 2595.0 * (1.0 + SAMPLE_RATE as f64 / 2.0 / 700.0).log10();
    let hz = |j: usize| -> f64 { 700.0 * (10f64.powf(top * j as f64 / (k - 1) as f64 / 2595.0) - 1.0) };
    let mut idx = vec![0usize; BINS];
    let mut w = vec![0f32; BINS];
    let mut i = 1usize;
    for b in 0..BINS {
        let f = b as f64 * SAMPLE_RATE as f64 / N as f64;
        while i < k - 1 && hz(i) <= f {
            i += 1;
        }
        let a = (f - hz(i - 1)) / (hz(i) - hz(i - 1));
        idx[b] = i - 1;
        w[b] = a.clamp(0.0, 1.0) as f32;
    }
    (idx, w)
}

#[allow(clippy::too_many_arguments)]
fn vocode(m: &Model, lf0: &[f32], env: &[f32], t_len: usize, out_h: &mut [f32], out_n: &mut [f32]) {
    let n = t_len * HOP;
    let k_bands = m.kh + m.kn + m.kp;
    let mut pul = vec![0f32; n + WIN];
    let mut noi = vec![0f32; n + WIN];
    let mut f0 = vec![0f32; t_len + 1];
    let fft = Fft::new();
    let mut rng = Rng::new(0x9E37_79B9);
    for t in 0..t_len {
        f0[t] = (220.0 * (lf0[t] as f64).exp()) as f32;
    }
    f0[t_len] = f0[t_len - 1];
    let depth = 0.9 / (1.0 + (-(m.w[m.nmod] as f64)).exp());
    let off = m.w[m.nmod + 1] as f64;
    let mut ph0 = 0.0f64;
    for t in 0..t_len {
        let a = f0[t] as f64;
        let df = f0[t + 1] as f64 - a;
        for i in 0..HOP {
            let mut ph = ph0 + (a * i as f64 + df * (i * i) as f64 / (2.0 * HOP as f64)) / SAMPLE_RATE as f64;
            ph -= ph.floor();
            let h = 0.48 * SAMPLE_RATE as f64 / (a + df * i as f64 / HOP as f64);
            let nh = h.floor();
            let d = if ph > 0.5 { ph - 1.0 } else { ph };
            let s = 2.0 * (PI * d).sin();
            let dk = if s.abs() < 1e-4 { nh } else { (2.0 * PI * (nh + 0.5) * d).sin() / s - 0.5 };
            let j = t * HOP + i;
            pul[j] = ((dk + (h - nh) * (2.0 * PI * (nh + 1.0) * d).cos()) * (2.0 / h).sqrt()) as f32;
            let g = rng.gauss() as f64;
            noi[j] = (g * (1.0 + depth * (2.0 * PI * ph + off).cos())) as f32;
        }
        ph0 += (a * HOP as f64 + df * (HOP as f64 - 1.0) / 2.0) / SAMPLE_RATE as f64;
        ph0 -= ph0.floor();
    }
    let (ih, wh) = interp_table(m.kh);
    let (in_, wn) = interp_table(m.kn);
    let mut gp = [0f32; BINS];
    for b in 0..BINS {
        let mut s = 0f64;
        for q in 1..=16 {
            s += m.w[m.phase + q - 1] as f64 * (q as f64 * PI * b as f64 / (N / 2) as f64).sin()
                / (1.0 + q as f64 / 4.0);
        }
        gp[b] = s as f32;
    }
    let mut win = [0f32; WIN];
    for i in 0..WIN {
        win[i] = (0.25 - 0.25 * (2.0 * PI * i as f64 / WIN as f64).cos()) as f32;
    }
    for v in out_h.iter_mut() {
        *v = 0.0;
    }
    for v in out_n.iter_mut() {
        *v = 0.0;
    }
    let mut re = [0f32; N];
    let mut im = [0f32; N];
    let mut xr = [0f32; N];
    let mut xi = [0f32; N];
    let mut yr = [0f32; N];
    let mut yi = [0f32; N];
    let mut lh = [0f32; BINS];
    let mut ln = [0f32; BINS];
    let mut fr = vec![0f32; k_bands];
    let mut lgbuf = [0f32; BINS * 2];
    let _ = &mut lgbuf;
    for mm in 0..=2 * t_len {
        let i0: isize = if mm > 0 { ((mm - 1) >> 1) as isize } else { -1 };
        let w = if mm & 1 != 0 { 0.0f32 } else { 0.5f32 };
        let a = i0.clamp(0, t_len as isize - 1) as usize;
        let b = (i0 + 1).clamp(0, t_len as isize - 1) as usize;
        for k in 0..k_bands {
            fr[k] = env[a * k_bands + k] * (1.0 - w) + env[b * k_bands + k] * w;
        }
        for k in 0..BINS {
            lh[k] = fr[ih[k]] * (1.0 - wh[k]) + fr[ih[k] + 1] * wh[k];
            ln[k] = fr[m.kh + in_[k]] * (1.0 - wn[k]) + fr[m.kh + in_[k] + 1] * wn[k];
        }
        // kp 为 0（发布模型），ex 直接等于 gp；仍保留通用写法以便模型升级。
        let mut ex = gp;
        if m.kp > 0 {
            for q in 0..m.kp {
                let fp = fr[m.kh + m.kn + q];
                for k in 0..BINS {
                    ex[k] += fp * ((q as f32 + 1.0) * PI as f32 * k as f32 / (N / 2) as f32).sin()
                        / (1.0 + (q as f32 + 1.0) / 4.0);
                }
            }
        }
        for k in 0..N {
            let q = if k < BINS { k } else { N - k };
            re[k] = lh[q] / N as f32;
            im[k] = ln[q] / N as f32;
        }
        fft.run(&mut re, &mut im);
        for k in 1..N / 2 {
            re[k] *= 2.0;
            im[k] *= 2.0;
            re[N - k] = 0.0;
            im[N - k] = 0.0;
        }
        fft.run(&mut re, &mut im);
        for i in 0..N {
            let j = mm as isize * SUB as isize - 2 * SUB as isize + i as isize;
            if i < WIN && j >= 0 && (j as usize) < n {
                xr[i] = pul[j as usize] * win[i];
                xi[i] = noi[j as usize] * win[i];
            } else {
                xr[i] = 0.0;
                xi[i] = 0.0;
            }
        }
        fft.run(&mut xr, &mut xi);
        for k in 0..BINS {
            let q = (N - k) & (N - 1);
            let ph = 0.5 * (im[k] - im[q]) + ex[k];
            let pn = -0.5 * (re[k] - re[q]);
            let ar = 0.5 * (xr[k] + xr[q]);
            let ai = 0.5 * (xi[k] - xi[q]);
            let br = 0.5 * (xi[k] + xi[q]);
            let bi = -0.5 * (xr[k] - xr[q]);
            let gh = lh[k].clamp(-14.0, 6.0).exp();
            let gn = ln[k].clamp(-14.0, 6.0).exp();
            let (hr, hi) = (gh * ph.cos(), gh * ph.sin());
            let (nr, ni) = (gn * pn.cos(), gn * pn.sin());
            let hr2 = ar * hr - ai * hi;
            let hi2 = ar * hi + ai * hr;
            let nr2 = br * nr - bi * ni;
            let ni2 = br * ni + bi * nr;
            let (mut hi3, mut ni3) = (hi2, ni2);
            if k == 0 || k == N / 2 {
                hi3 = 0.0;
                ni3 = 0.0;
            }
            yr[k] = (hr2 - ni3) / N as f32;
            yi[k] = -(hi3 + nr2) / N as f32;
            if k > 0 && k < N / 2 {
                yr[N - k] = (hr2 + ni3) / N as f32;
                yi[N - k] = (hi3 - nr2) / N as f32;
            }
        }
        fft.run(&mut yr, &mut yi);
        for i in 0..N {
            let j = mm as isize * SUB as isize - 2 * SUB as isize + i as isize;
            if j >= 0 && (j as usize) < n {
                out_h[j as usize] += yr[i];
                out_n[j as usize] -= yi[i];
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 对外接口
// ---------------------------------------------------------------------------

pub struct LvdouTts {
    model: Model,
}

impl LvdouTts {
    /// 解码内嵌权重（约 89 KB 压缩权重 → 约 636 KB float32 常驻内存）。
    pub fn new() -> Result<Self, String> {
        Ok(Self { model: Model::load(MODEL_BYTES)? })
    }

    /// 合成带声调拼音串，返回 24 kHz 单声道 float32 波形（已做响度归一化）。
    pub fn synthesize(&self, pinyin: &str, speed: f32) -> Result<Vec<f32>, String> {
        let m = &self.model;
        let (ids, tones, brk) = parse_pinyin(pinyin);
        let l_len = ids.len();
        if l_len == 0 {
            return Err("没有可合成的拼音".into());
        }
        let d = m.d;
        let mut x = vec![0f32; l_len * d];
        for i in 0..l_len {
            let a = m.e_ph + ids[i] as usize * d;
            let b = m.e_tone + tones[i] as usize * d;
            let c = m.e_brk + brk[i] as usize * d;
            let prev = if i > 0 { brk[i - 1] as usize } else { 4 };
            let pp = m.e_prev + prev * d;
            for k in 0..d {
                x[i * d + k] = m.w[a + k] + m.w[b + k] + m.w[c + k] + m.w[pp + k];
            }
        }
        for l in 0..m.enc {
            m.run_block(l, &mut x, l_len, 1 + l % 3);
        }
        // 时长（帧）：expm1(dur_w·x + dur_b)
        let mut lens = vec![0f64; l_len];
        for i in 0..l_len {
            let v = m.dot(m.dur_w, 0, &x[i * d..i * d + d], d) + m.w[m.dur_b];
            lens[i] = (v as f64).exp_m1();
        }
        let speed = if speed > 0.2 { speed as f64 } else { 1.0 };
        let mut dur = vec![0i32; l_len];
        let mut acc = 0f64;
        let mut last = 0i32;
        for i in 0..l_len {
            let v = lens[i] / speed;
            acc += if v < 1.0 { 1.0 } else { v };
            let e = (acc + 0.5).floor() as i32;
            dur[i] = e - last;
            last = e;
        }
        // pitch
        let dp = m.dp;
        let mut t_total = 0usize;
        for v in dur.iter_mut() {
            if *v < 1 {
                *v = 1;
            }
            t_total += *v as usize;
        }
        let t_len = t_total;
        if t_len == 0 {
            return Err("合成时长为空".into());
        }
        let mut ix = vec![0usize; t_len];
        let mut pos = vec![0f32; t_len * 5];
        let mut t = 0usize;
        for i in 0..l_len {
            let n = dur[i] as usize;
            for o in 0..n {
                let e = o.min(n - 1 - o) as f32;
                let r = (o as f32 + 0.5) / n as f32;
                let p = &mut pos[t * 5..t * 5 + 5];
                ix[t] = i;
                p[0] = r;
                p[1] = 1.0 - r;
                p[2] = ((n as f32).ln_1p()) * 0.25;
                p[3] = (e.min(8.0)) / 8.0;
                t += 1;
            }
        }
        let mut u = vec![0f32; t_len * dp];
        let mut tm = vec![0f32; t_len * dp];
        let mut hid = vec![0f32; 2 * dp];
        for t in 0..t_len {
            let xi = ix[t];
            for k in 0..dp {
                let v = m.dot(m.p_in, k * d, &x[xi * d..xi * d + d], d)
                    + m.dot(m.p_pos, k * 4, &pos[t * 5..t * 5 + 4], 4);
                u[t * dp + k] = v;
            }
        }
        for l in 0..m.pit {
            let bi = m.enc + l;
            let dil = 1usize << (l % 3);
            // 音高块：d=dp, h=2dp, k=kd
            let blk = m.blocks[bi];
            let bd = blk.d;
            let bh = blk.h;
            let kk = blk.k;
            tm.iter_mut().for_each(|v| *v = 0.0);
            for tt in 0..t_len {
                let y = &mut tm[tt * bd..(tt + 1) * bd];
                for j in 0..kk {
                    let s = tt as isize + (j as isize - (kk / 2) as isize) * dil as isize;
                    if s < 0 || s >= t_len as isize {
                        continue;
                    }
                    let xs = &u[s as usize * bd..s as usize * bd + bd];
                    for c in 0..bd {
                        y[c] += m.w[blk.dw + c * kk + j] * xs[c];
                    }
                }
                let mut e = 0.0f64;
                for c in 0..bd {
                    e += (y[c] as f64) * (y[c] as f64);
                }
                let nn = (1.0 / (e / bd as f64 + 1e-5).sqrt()) as f32;
                for c in 0..bd {
                    y[c] = y[c] * nn * m.w[blk.g + c] + m.w[blk.b + c];
                }
            }
            for tt in 0..t_len {
                let y = &tm[tt * bd..(tt + 1) * bd];
                for i in 0..bh {
                    let v = m.dot(blk.w1, i * bd, y, bd) + m.w[blk.b1 + i];
                    hid[i] = if v > 0.0 { v } else { 0.0 };
                }
                let xo = &mut u[tt * bd..(tt + 1) * bd];
                for c in 0..bd {
                    xo[c] += m.dot(blk.w2, c * bh, &hid, bh);
                }
            }
        }
        let mut lf0 = vec![0f32; t_len];
        let mut net = vec![0f32; t_len];
        for t in 0..t_len {
            let v = m.dot(m.p_out, 0, &u[t * dp..t * dp + dp], dp) + m.w[m.p_b];
            lf0[t] = v;
            net[t] = v;
        }
        // render
        let mut y = vec![0f32; t_len * d];
        for t in 0..t_len {
            pos[t * 5 + 4] = net[t] * 2.0;
        }
        for t in 0..t_len {
            let xi = ix[t];
            let p = &pos[t * 5..t * 5 + 5];
            for k in 0..d {
                y[t * d + k] = x[xi * d + k] + m.dot(m.d_pos, k * 5, p, 5);
            }
        }
        for l in 0..m.dec {
            let bi = m.enc + m.pit + l;
            m.run_block(bi, &mut y, t_len, 1usize << (l % 3));
        }
        let k_bands = m.kh + m.kn + m.kp;
        let mut env = vec![0f32; t_len * k_bands];
        for t in 0..t_len {
            for k in 0..k_bands {
                env[t * k_bands + k] = m.dot(m.out_w, k * d, &y[t * d..t * d + d], d) + m.w[m.out_b + k];
            }
        }
        let n_samples = t_len * HOP;
        let mut out_h = vec![0f32; n_samples];
        let mut out_n = vec![0f32; n_samples];
        vocode(m, &lf0, &env, t_len, &mut out_h, &mut out_n);
        // 与网页端 mixdown 一致的响度归一化（0.17 目标 RMS + tanh 限幅）。
        let mut mix = vec![0f32; n_samples];
        for i in 0..n_samples {
            mix[i] = out_h[i] + out_n[i];
        }
        let mut lv: Vec<f32> = Vec::with_capacity(n_samples / HOP + 1);
        let mut max = 0f32;
        let mut i = 0usize;
        while i + HOP <= n_samples {
            let mut s = 0f32;
            for j in i..i + HOP {
                s += mix[j] * mix[j];
            }
            let v = s / HOP as f32;
            lv.push(v);
            if v > max {
                max = v;
            }
            i += HOP;
        }
        let thr = max * 0.01;
        let mut sum = 0f32;
        let mut cnt = 0usize;
        for &v in &lv {
            if v > thr {
                sum += v;
                cnt += 1;
            }
        }
        let rms = if cnt > 0 { (sum / cnt as f32).sqrt() } else { 0.0 };
        let g = if rms > 1e-5 { 0.17 / rms } else { 0.0 };
        for v in mix.iter_mut() {
            *v = (*v * g).tanh();
        }
        Ok(mix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_loads_and_synthesizes() {
        let tts = LvdouTts::new().expect("lvdou 模型加载");
        let t0 = std::time::Instant::now();
        let wav = tts.synthesize("ni3 hao3", 1.0).expect("合成失败");
        let dt = t0.elapsed();
        assert!(wav.len() > SAMPLE_RATE as usize / 4, "样本数 {}", wav.len());
        let peak = wav.iter().fold(0f32, |a, &b| a.max(b.abs()));
        assert!(peak > 0.05 && peak <= 1.0, "峰值 {peak}");
        eprintln!("lvdou 合成 ni3 hao3：{} 样本，用时 {:?}", wav.len(), dt);
    }

    #[test]
    fn parse_pinyin_basic() {
        let (ids, tones, _brk) = parse_pinyin("zao3 shang4 hao3");
        assert!(!ids.is_empty());
        assert_eq!(ids[0], ID_BOS);
        assert_eq!(*ids.last().unwrap(), ID_EOS);
        assert!(tones.iter().any(|&t| t == 3));
        assert!(parse_pinyin("___").0.is_empty());
    }
}
