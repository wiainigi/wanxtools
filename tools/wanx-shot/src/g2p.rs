//! 汉字转拼音：芝麻 G2P 的 ZG2W 字典模型（约 49 KiB，随 exe 内嵌）。
//!
//! - 模型为算术编码的上下文读音表 + 32 位词哈希短语表：常见双字/三字/四字词直接
//!   查表覆盖多音字读音，其余单字由上下文（前后汉字）查表消歧；
//! - 支持数字、百分数、小数、常见英文缩写，以及句内停顿、问号、感叹号；
//! - 输出为 `ni3 hao3 _ jin1 tian1 ...` 形式的带声调拼音串，直接交给 `lvdou` 合成；
//! - 权重基于标贝 BZNSYP 语料训练，仅限非商业用途，详见 `assets/lvdou/NOTICE.txt`。

use crate::g2p_table::{N_PY, PINYIN_TABLE};

/// 内嵌的 ZG2W 字典模型（50,204 字节）。
const MODEL_BYTES: &[u8] = include_bytes!("../assets/lvdou/g2p-dict.zg2u");

const CDF_TOT: i64 = 16384;
const MAX_CANDS: usize = 3;

const C1: u64 = 0x9E37_79B9_7F4A_7C15;
const C2: u64 = 0xBF58_476D_1CE4_E5B9;
const C3: u64 = 0x94D0_49BB_1331_11EB;
const C4: u64 = 0x517C_C1B7_2722_0A95;
const C5: u64 = -6510706567099710919i64 as u64;

#[inline]
fn rd16(d: &[u8], at: &mut usize) -> usize {
    let v = d[*at] as usize | ((d[*at + 1] as usize) << 8);
    *at += 2;
    v
}

struct BitReader<'a> {
    d: &'a [u8],
    bit: usize,
    nb: usize,
}

impl<'a> BitReader<'a> {
    fn new(d: &'a [u8], nbytes: usize) -> Self {
        Self { d, bit: 0, nb: nbytes * 8 }
    }

    fn bit(&mut self) -> u32 {
        if self.bit < self.nb && (self.bit >> 3) < self.d.len() {
            let b = ((self.d[self.bit >> 3] >> (7 - (self.bit & 7))) & 1) as u32;
            self.bit += 1;
            b
        } else {
            0
        }
    }

    fn bits(&mut self, k: usize) -> u32 {
        let mut v = 0u32;
        for _ in 0..k {
            v = (v << 1) | self.bit();
        }
        v
    }

    /// 递增序列的 Golomb-Rice 风格编码：一元码 q + k 位尾数 r，值 = 前值 + 1 + (q<<k | r)。
    fn get_gr(&mut self, count: usize, k: usize, base: u32) -> Vec<u32> {
        let mut out = Vec::with_capacity(count);
        let mut prev = base.wrapping_sub(1);
        for _ in 0..count {
            let mut q = 0u32;
            while self.bit() == 1 {
                q += 1;
            }
            let r = self.bits(k);
            prev = prev.wrapping_add(1).wrapping_add((q << k) | r);
            out.push(prev);
        }
        out
    }
}

struct ArithDec<'a> {
    d: &'a [u8],
    bit: usize,
    nb: usize,
    lo: i64,
    hi: i64,
    val: i64,
}

impl<'a> ArithDec<'a> {
    fn new(d: &'a [u8]) -> Self {
        let mut s = Self { d, bit: 0, nb: d.len() * 8, lo: 0, hi: (1i64 << 30) - 1, val: 0 };
        for _ in 0..30 {
            s.val = (s.val << 1) | s.next_bit() as i64;
        }
        s
    }

    fn next_bit(&mut self) -> u32 {
        if self.bit < self.nb {
            let b = ((self.d[self.bit >> 3] >> (7 - (self.bit & 7))) & 1) as u32;
            self.bit += 1;
            b
        } else {
            0
        }
    }

    fn decode(&mut self, cdf: &[i64], n: usize) -> usize {
        const HALF: i64 = 1 << 29;
        const QTR: i64 = 1 << 28;
        let rng = self.hi - self.lo + 1;
        let scaled = ((self.val - self.lo + 1) * CDF_TOT - 1) / rng;
        let mut l = 0usize;
        let mut r = n - 1;
        while l < r {
            let m = (l + r + 1) >> 1;
            if cdf[m] <= scaled {
                l = m;
            } else {
                r = m - 1;
            }
        }
        self.hi = self.lo + (rng * cdf[l + 1]) / CDF_TOT - 1;
        self.lo += (rng * cdf[l]) / CDF_TOT;
        loop {
            if self.hi < HALF {
            } else if self.lo >= HALF {
                self.val -= HALF;
                self.lo -= HALF;
                self.hi -= HALF;
            } else if self.lo >= QTR && self.hi < 3 * QTR {
                self.val -= QTR;
                self.lo -= QTR;
                self.hi -= QTR;
            } else {
                break;
            }
            self.lo <<= 1;
            self.hi = (self.hi << 1) | 1;
            self.val = (self.val << 1) | self.next_bit() as i64;
        }
        l
    }
}

fn build_cdf_from_w(w: &[f64], n: usize) -> Vec<i64> {
    let mut tot = 0.0f64;
    for &v in &w[..n] {
        tot += v;
    }
    let mut f = vec![0i64; n];
    let mut csum = 0i64;
    let mut best = 0usize;
    for i in 0..n {
        let p = if tot > 0.0 { w[i] / tot } else { 1.0 / n as f64 };
        let mut c = (p * (CDF_TOT - n as i64) as f64).round() as i64;
        if c < 1 {
            c = 1;
        }
        f[i] = c;
        csum += c;
        if c > f[best] {
            best = i;
        }
    }
    f[best] += CDF_TOT - csum;
    if f[best] < 1 {
        csum = 0;
        best = 0;
        for i in 0..n {
            if f[i] < 1 {
                f[i] = 1;
            }
            csum += f[i];
            if f[i] > f[best] {
                best = i;
            }
        }
        f[best] += CDF_TOT - csum;
    }
    let mut cdf = vec![0i64; n + 1];
    for i in 0..n {
        cdf[i + 1] = cdf[i] + f[i];
    }
    cdf
}

fn build_u8_cdf(q: &[u8], n: usize) -> Vec<i64> {
    let w: Vec<f64> = q[..n].iter().map(|&v| (v as f64) * (v as f64)).collect();
    build_cdf_from_w(&w, n)
}

fn build_nibble_cdf(q: &[u8], n: usize) -> Vec<i64> {
    let mut w = vec![0f64; n];
    for i in 0..n {
        let b = q[i >> 1];
        let mut v = if i & 1 != 0 { (b >> 4) & 0x0F } else { b & 0x0F };
        if v < 1 {
            v = 1;
        }
        w[i] = (v as f64).powf(2.2);
    }
    build_cdf_from_w(&w, n)
}

fn bsearch_u32(arr: &[u32], key: u32) -> Option<usize> {
    arr.binary_search(&key).ok()
}

/// 24 位上下文哈希（hash8 版本，V/W 模型使用 24 位掩码）。
fn ctx_hash(tag: u64, cp_p: u32, cp_c: u32, cp_n: u32) -> u32 {
    let mut h = tag
        .wrapping_mul(C1)
        .wrapping_add((cp_p as u64).wrapping_mul(C2))
        .wrapping_add((cp_c as u64).wrapping_mul(C3))
        .wrapping_add((cp_n as u64).wrapping_mul(C4))
        .wrapping_add(C5);
    h = (h ^ (h >> 30)).wrapping_mul(C2);
    h = (h ^ (h >> 27)).wrapping_mul(C3);
    h ^= h >> 31;
    (h & 0xFF_FFFF) as u32
}

/// 词哈希（用于 ZG2W 短语表）：与上游 `func23` 完全一致。
fn word_hash(cps: &[u32]) -> u32 {
    let mut h = (cps.len() as u64).wrapping_mul(C1);
    for &cp in cps {
        let x = (cp as u64).wrapping_mul(C2).wrapping_add(C2) ^ h;
        h = x.wrapping_mul(C3) ^ (x >> 30);
    }
    let t = (h ^ (h >> 27)).wrapping_mul(C2);
    (t ^ (t >> 31)) as u32
}

struct G2pModel {
    cps: Vec<u32>,
    ov2_keys: Vec<u32>,
    ov3_keys: Vec<u32>,
    ov3_vals: Vec<u8>,
    k_nc: Vec<u8>,
    k_off: Vec<i32>,
    k_py: Vec<u16>,
    k_tone: Vec<u8>,
    // ZG2W 字典扩展
    keys1: Vec<u32>,
    keys2: Vec<u32>,
    d_off: Vec<i32>,
    d_nc: Vec<u8>,
    d_pos: Vec<u8>,
    ext_py: Vec<u16>,
    ext_tone: Vec<u8>,
    is_w: bool,
}

impl G2pModel {
    fn load(dp: &[u8]) -> Result<Self, String> {
        if dp.len() < 24 || &dp[0..4] != b"ZG2W" {
            return Err("G2P 模型文件头无效（需要 ZG2W 字典模型）".into());
        }
        let mut at = 4usize;
        let n_k = rd16(dp, &mut at);
        let n_ov2 = rd16(dp, &mut at);
        let n_ov3 = rd16(dp, &mut at);
        let n_gr = rd16(dp, &mut at);
        let k_cp = dp[at] as usize;
        let k_ov2 = dp[at + 1] as usize;
        let k_ov3 = dp[at + 2] as usize;
        at += 3;
        // ZG2W 额外头：keys1 条目数、keys2 条目数、字典位流字节数、两套 GR 位宽
        let n_keys1 = rd16(dp, &mut at);
        let n_keys2 = rd16(dp, &mut at);
        let dict_bits_bytes = rd16(dp, &mut at);
        let k_dict1 = dp[at] as usize;
        let k_dict2 = dp[at + 1] as usize;
        at += 2;

        let nc_q = &dp[at..at + MAX_CANDS];
        at += MAX_CANDS;
        let t_q = &dp[at..at + 5];
        at += 5;
        let py_nib_len = (N_PY + 1) >> 1;
        let py_q = &dp[at..at + py_nib_len];
        at += py_nib_len;
        if at + n_gr > dp.len() {
            return Err("G2P 模型位流越界".into());
        }
        let gr = BitReader::new(&dp[at..at + n_gr], n_gr);
        at += n_gr;
        let mut gr = gr;
        let cps = gr.get_gr(n_k, k_cp, 0x4E00);
        let ov2_keys = gr.get_gr(n_ov2, k_ov2, 0);
        let ov3_keys = gr.get_gr(n_ov3, k_ov3, 0);
        let mut ov3_vals = Vec::with_capacity(n_ov3);
        for _ in 0..n_ov3 {
            ov3_vals.push(gr.bits(2) as u8);
        }

        // ZG2W 字典位流
        if at + dict_bits_bytes > dp.len() {
            return Err("G2P 字典位流越界".into());
        }
        let mut wb = BitReader::new(&dp[at..at + dict_bits_bytes], dict_bits_bytes);
        at += dict_bits_bytes;
        let keys1 = wb.get_gr(n_keys1, k_dict1, 0);
        let keys2 = wb.get_gr(n_keys2, k_dict2, 0);
        let mut d_off = Vec::with_capacity(n_keys1);
        let mut d_nc = Vec::with_capacity(n_keys1);
        let mut d_pos = Vec::new();
        let mut running = 0i32;
        for _ in 0..n_keys1 {
            d_off.push(running);
            let nc = wb.bits(2) as u8 + 1;
            d_nc.push(nc);
            for _ in 0..nc {
                d_pos.push(wb.bits(2) as u8);
            }
            running += nc as i32;
        }
        let n_total = running as usize;

        // 算术编码段：核心读音表 + 字典候选的拼音/声调
        let nc_cdf = build_u8_cdf(nc_q, MAX_CANDS);
        let t_cdf = build_u8_cdf(t_q, 5);
        let py_cdf = build_nibble_cdf(py_q, N_PY);
        let mut ad = ArithDec::new(&dp[at..]);
        let mut k_nc = vec![0u8; n_k];
        let mut k_off = vec![0i32; n_k];
        let mut n_ent = 0usize;
        for i in 0..n_k {
            k_off[i] = n_ent as i32;
            let nc = ad.decode(&nc_cdf, MAX_CANDS) as u8 + 1;
            k_nc[i] = nc;
            n_ent += nc as usize;
        }
        let mut k_py = vec![0u16; n_ent];
        let mut k_tone = vec![0u8; n_ent];
        for i in 0..n_ent {
            k_py[i] = ad.decode(&py_cdf, N_PY) as u16;
        }
        for i in 0..n_ent {
            k_tone[i] = ad.decode(&t_cdf, 5) as u8 + 1;
        }
        let mut ext_py = vec![0u16; n_total];
        let mut ext_tone = vec![0u8; n_total];
        for i in 0..n_total {
            ext_py[i] = ad.decode(&py_cdf, N_PY) as u16;
        }
        for i in 0..n_total {
            ext_tone[i] = ad.decode(&t_cdf, 5) as u8 + 1;
        }

        Ok(Self {
            cps, ov2_keys, ov3_keys, ov3_vals, k_nc, k_off, k_py, k_tone, keys1, keys2, d_off,
            d_nc, d_pos, ext_py, ext_tone, is_w: true,
        })
    }

    /// 首候选读音（对应上游词典命中回退路径：不做上下文消歧）。
    fn first_reading(&self, c: u32) -> Option<(&'static str, u8)> {
        let ki = bsearch_u32(&self.cps, c)?;
        let ent = self.k_off[ki] as usize;
        Some((PINYIN_TABLE[self.k_py[ent] as usize], self.k_tone[ent]))
    }

    /// 单字读音查找（对应上游 func29）：上下文哈希消歧 + 多候选索引。
    fn char_reading(&self, c: u32, cp_p: u32, cp_n: u32) -> Option<(&'static str, u8)> {
        let ki = bsearch_u32(&self.cps, c)?;
        let nc = self.k_nc[ki] as usize;
        let mut chosen = 0usize;
        if nc >= 2 {
            let hs = [
                ctx_hash(3, cp_p, c, cp_n),
                ctx_hash(2, 0, c, cp_n),
                ctx_hash(1, cp_p, c, 0),
            ];
            let mut done = false;
            if nc > 2 {
                for &h in &hs {
                    if let Some(pos) = bsearch_u32(&self.ov3_keys, h) {
                        let v = self.ov3_vals[pos] as usize;
                        if v < nc {
                            chosen = v;
                            done = true;
                            break;
                        }
                    }
                }
            }
            if !done {
                for &h in &hs {
                    if bsearch_u32(&self.ov2_keys, h).is_some() {
                        chosen = 1.min(nc - 1);
                        break;
                    }
                }
            }
        }
        let ent = self.k_off[ki] as usize + chosen;
        Some((PINYIN_TABLE[self.k_py[ent] as usize], self.k_tone[ent]))
    }
}

// ---------------------------------------------------------------------------
// 数值 / 英文缩写 / 文本归一化
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Syl {
    py: &'static str,
    tone: u8,
    sep: u8, // 0=无, 1='_', 2='?', 3='!'
    /// 原字符码点（数字/字母生成的音节为 0），用于「一/不」按字判定变调。
    cp: u32,
    /// 分词编号：同一个词（字典命中或单字）共享编号，0 表示非汉字音节。
    /// 词内上声连读只在同一编号内进行。
    tok: u32,
}

const DIGIT_PY: [&str; 10] = ["ling", "yi", "er", "san", "si", "wu", "liu", "qi", "ba", "jiu"];
const DIGIT_T: [u8; 10] = [2, 1, 4, 1, 4, 3, 4, 1, 1, 3];

fn emit_digit(d: i32, out: &mut Vec<Syl>) {
    if (0..=9).contains(&d) {
        out.push(Syl { py: DIGIT_PY[d as usize], tone: DIGIT_T[d as usize], sep: 0, cp: 0, tok: 0 });
    }
}

fn emit_4(v: u64, lead_zero: bool, out: &mut Vec<Syl>, num_start: usize) {
    let seg_start = out.len();
    let mut need_zero = lead_zero;
    let units = [1000u64, 100, 10, 1];
    let upy = ["qian", "bai", "shi", ""];
    let ut = [1u8, 3, 2, 0];
    let mut v = v;
    for i in 0..4 {
        let q = v / units[i];
        v %= units[i];
        if q > 0 {
            if need_zero {
                emit_digit(0, out);
                need_zero = false;
            }
            if !(i == 2 && q == 1 && !lead_zero && out.len() == num_start) {
                emit_digit(q as i32, out);
            }
            if ut[i] != 0 {
                out.push(Syl { py: upy[i], tone: ut[i], sep: 0, cp: 0, tok: 0 });
            }
        } else {
            need_zero = out.len() > seg_start;
        }
    }
}

fn emit_int_mandarin(mut n: u64, out: &mut Vec<Syl>) {
    if n == 0 {
        emit_digit(0, out);
        return;
    }
    let num_start = out.len();
    if n >= 100_000_000 {
        emit_4(n / 100_000_000, false, out, num_start);
        out.push(Syl { py: "yi", tone: 4, sep: 0, cp: 0, tok: 0 });
        n %= 100_000_000;
        if n > 0 && n < 10_000_000 {
            emit_digit(0, out);
        }
    }
    if n >= 10_000 {
        emit_4(n / 10_000, false, out, num_start);
        out.push(Syl { py: "wan", tone: 4, sep: 0, cp: 0, tok: 0 });
        n %= 10_000;
        if n > 0 && n < 1000 {
            emit_digit(0, out);
        }
    }
    if n > 0 {
        if (10..=19).contains(&n) && out.len() == num_start {
            out.push(Syl { py: "shi", tone: 2, sep: 0, cp: 0, tok: 0 });
            if n > 10 {
                emit_digit((n - 10) as i32, out);
            }
        } else {
            emit_4(n, false, out, num_start);
        }
    }
}

fn emit_ascii_letter(ch: char, out: &mut Vec<Syl>) {
    const LMAPS: [(char, &str, u8, Option<(&str, u8)>); 26] = [
        ('A', "ei", 1, None),
        ('B', "bi", 4, None),
        ('C', "xi", 1, None),
        ('D', "di", 4, None),
        ('E', "yi", 4, None),
        ('F', "ai", 4, Some(("fu", 5))),
        ('G', "ji", 4, None),
        ('H', "ei", 1, Some(("chi", 5))),
        ('I', "ai", 4, None),
        ('J', "zhei", 4, None),
        ('K', "kei", 1, None),
        ('L', "ai", 4, Some(("er", 5))),
        ('M', "ai", 4, Some(("mu", 5))),
        ('N', "en", 1, None),
        ('O', "ou", 1, None),
        ('P', "pi", 4, None),
        ('Q', "qiu", 1, None),
        ('R', "a", 4, Some(("er", 5))),
        ('S', "ai", 4, Some(("si", 5))),
        ('T', "ti", 4, None),
        ('U', "you", 1, None),
        ('V', "wei", 4, None),
        ('W', "da", 4, Some(("bu", 5))),
        ('X', "ai", 4, Some(("ke", 5))),
        ('Y', "wai", 1, None),
        ('Z', "zei", 4, None),
    ];
    let c = ch.to_ascii_uppercase();
    if c.is_ascii_uppercase() {
        let m = LMAPS[(c as u8 - b'A') as usize];
        out.push(Syl { py: m.1, tone: m.2, sep: 0, cp: 0, tok: 0 });
        if let Some((p2, t2)) = m.3 {
            out.push(Syl { py: p2, tone: t2, sep: 0, cp: 0, tok: 0 });
        }
    }
}

fn ascii_match_ci(s: &[u32], i: usize, pat: &str) -> bool {
    let pb = pat.as_bytes();
    for (k, &pc) in pb.iter().enumerate() {
        if i + k >= s.len() {
            return false;
        }
        let mut c = s[i + k];
        if (b'a' as u32..=b'z' as u32).contains(&c) {
            c -= 32;
        }
        if c != pc as u32 {
            return false;
        }
    }
    let k = pb.len();
    if i + k < s.len() && is_alpha(s[i + k]) {
        return false;
    }
    true
}

fn is_hanzi(c: u32) -> bool {
    (0x4E00..=0x9FFF).contains(&c)
}

fn is_digit(c: u32) -> bool {
    (b'0' as u32..=b'9' as u32).contains(&c)
}

fn is_alpha(c: u32) -> bool {
    (b'A' as u32..=b'Z' as u32).contains(&c) || (b'a' as u32..=b'z' as u32).contains(&c)
}

fn push_syl(out: &mut Vec<Syl>, py: &'static str, tone: u8) {
    out.push(Syl { py, tone, sep: 0, cp: 0, tok: 0 });
}

pub struct G2p {
    model: G2pModel,
}

impl G2p {
    pub fn new() -> Result<Self, String> {
        Ok(Self { model: G2pModel::load(MODEL_BYTES)? })
    }

    /// 把任意文本转为带声调拼音串（句内停顿 `_`，问号 `?`，感叹号 `!`）。
    pub fn convert(&self, text: &str) -> String {
        run_standalone(&self.model, text)
    }
}

fn run_standalone(m: &G2pModel, text: &str) -> String {
    // 解码为码点，并把全角数字/字母归一化为半角
    let mut s: Vec<u32> = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let mut c = ch as u32;
        if (0xFF10..=0xFF19).contains(&c) {
            c = c - 0xFF10 + '0' as u32;
        } else if (0xFF21..=0xFF3A).contains(&c) {
            c = c - 0xFF21 + 'A' as u32;
        } else if (0xFF41..=0xFF5A).contains(&c) {
            c = c - 0xFF41 + 'a' as u32;
        }
        s.push(c);
    }

    let mut syls: Vec<Syl> = Vec::new();
    let mut tok_id: u32 = 0;
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i];
        // 标点/停顿
        if matches!(c, 0x3001 | 0xFF0C | 0x2C | 0x3002 | 0x2E | 0xFF1B | 0x3B | 0xFF1A | 0x3A) {
            if let Some(last) = syls.last_mut() {
                if last.sep == 0 {
                    last.sep = 1;
                }
            }
            i += 1;
            continue;
        }
        if c == '?' as u32 || c == 0xFF1F {
            if let Some(last) = syls.last_mut() {
                last.sep = 2;
            }
            i += 1;
            continue;
        }
        if c == '!' as u32 || c == 0xFF01 {
            if let Some(last) = syls.last_mut() {
                last.sep = 3;
            }
            i += 1;
            continue;
        }
        if matches!(c, 0x20 | 0x09 | 0x0A | 0x0D | 0x3000) {
            i += 1;
            continue;
        }

        // 数字：年份 / 百分数 / 小数 / 整数
        if is_digit(c) {
            let mut j = i;
            let mut val = 0u64;
            while j < s.len() && is_digit(s[j]) {
                val = val.saturating_mul(10).saturating_add((s[j] - '0' as u32) as u64);
                j += 1;
            }
            let has_dot = j + 1 < s.len() && s[j] == '.' as u32 && is_digit(s[j + 1]);
            let is_year = j - i == 4 && !has_dot && j < s.len() && s[j] == 0x5E74;
            if is_year {
                for k in i..j {
                    emit_digit((s[k] - '0' as u32) as i32, &mut syls);
                }
            } else {
                let mut pct_pos = j;
                if has_dot {
                    pct_pos = j + 1;
                    while pct_pos < s.len() && is_digit(s[pct_pos]) {
                        pct_pos += 1;
                    }
                }
                let is_pct = pct_pos < s.len() && s[pct_pos] == '%' as u32;
                if is_pct {
                    push_syl(&mut syls, "bai", 3);
                    push_syl(&mut syls, "fen", 1);
                    push_syl(&mut syls, "zhi", 1);
                }
                if j - i <= 12 {
                    emit_int_mandarin(val, &mut syls);
                } else {
                    for k in i..j {
                        emit_digit((s[k] - '0' as u32) as i32, &mut syls);
                    }
                }
                if has_dot {
                    push_syl(&mut syls, "dian", 3);
                    let mut k = j + 1;
                    while k < s.len() && is_digit(s[k]) {
                        emit_digit((s[k] - '0' as u32) as i32, &mut syls);
                        k += 1;
                    }
                    j = k;
                }
                if is_pct {
                    j = pct_pos + 1;
                }
            }
            i = j;
            continue;
        }

        // 常见英文缩写/术语
        if is_alpha(c) {
            if ascii_match_ci(&s, i, "KB") {
                push_syl(&mut syls, "kei", 1);
                push_syl(&mut syls, "bi", 4);
                i += 2;
                continue;
            }
            if ascii_match_ci(&s, i, "MB") {
                push_syl(&mut syls, "zhao", 4);
                i += 2;
                continue;
            }
            if ascii_match_ci(&s, i, "GB") {
                push_syl(&mut syls, "ji", 4);
                i += 2;
                continue;
            }
            if ascii_match_ci(&s, i, "WASM") {
                push_syl(&mut syls, "wa", 3);
                push_syl(&mut syls, "sai", 4);
                push_syl(&mut syls, "mu", 5);
                i += 4;
                continue;
            }
            if ascii_match_ci(&s, i, "TTS") {
                for ch in ['T', 'T', 'S'] {
                    emit_ascii_letter(ch, &mut syls);
                }
                i += 3;
                continue;
            }
            if ascii_match_ci(&s, i, "AI") {
                emit_ascii_letter('A', &mut syls);
                emit_ascii_letter('I', &mut syls);
                i += 2;
                continue;
            }
            if ascii_match_ci(&s, i, "B") {
                push_syl(&mut syls, "zi", 4);
                push_syl(&mut syls, "jie", 2);
                i += 1;
                continue;
            }
            if ascii_match_ci(&s, i, "HZ") {
                push_syl(&mut syls, "he", 4);
                push_syl(&mut syls, "zi", 1);
                i += 2;
                continue;
            }
            if ascii_match_ci(&s, i, "ZHIMA") {
                push_syl(&mut syls, "zhi", 1);
                push_syl(&mut syls, "ma", 5);
                i += 5;
                continue;
            }
            let mut j = i;
            while j < s.len() && is_alpha(s[j]) && j - i < 8 {
                emit_ascii_letter(char::from_u32(s[j]).unwrap_or('A'), &mut syls);
                j += 1;
            }
            while j < s.len() && is_alpha(s[j]) {
                j += 1;
            }
            i = j;
            continue;
        }

        // 汉字
        if is_hanzi(c) {
            let mut skip = 0usize;
            let tok = {
                tok_id += 1;
                tok_id
            };
            if m.is_w {
                // 最长 4 字的连续汉字窗口
                let mut maxlen = 0usize;
                while maxlen < 4 && i + maxlen < s.len() && is_hanzi(s[i + maxlen]) {
                    maxlen += 1;
                }
                let mut l = maxlen;
                while l >= 2 && skip == 0 {
                    let sub = &s[i..i + l];
                    let h = word_hash(sub);
                    if let Some(idx) = bsearch_u32(&m.keys1, h) {
                        let base = m.d_off[idx] as usize;
                        let nc = m.d_nc[idx] as usize;
                        for pos in 0..l {
                            let mut hit = None;
                            for j in 0..nc {
                                if m.d_pos[base + j] as usize == pos {
                                    hit = Some(base + j);
                                    break;
                                }
                            }
                            if let Some(e) = hit {
                                syls.push(Syl {
                                    py: PINYIN_TABLE[m.ext_py[e] as usize],
                                    tone: m.ext_tone[e],
                                    sep: 0,
                                    cp: s[i + pos],
                                    tok,
                                });
                            } else {
                                // 词内未被扩展读音覆盖的位置：取该字的首候选读音（不作上下文消歧）
                                let c2 = s[i + pos];
                                if let Some((py, t)) = m.first_reading(c2) {
                                    syls.push(Syl { py, tone: t, sep: 0, cp: c2, tok });
                                }
                            }
                        }
                        skip = l;
                        break;
                    }
                    if l <= 3 && bsearch_u32(&m.keys2, h).is_some() {
                        // 词表二：确认该词无需覆盖读音，整词按单字默认读音输出
                        for pos in 0..l {
                            let c2 = s[i + pos];
                            let p = if i + pos > 0 && is_hanzi(s[i + pos - 1]) {
                                s[i + pos - 1]
                            } else {
                                0
                            };
                            let n = if i + pos + 1 < s.len() && is_hanzi(s[i + pos + 1]) {
                                s[i + pos + 1]
                            } else {
                                0
                            };
                            if let Some((py, t)) = m.char_reading(c2, p, n) {
                                syls.push(Syl { py, tone: t, sep: 0, cp: c2, tok });
                            }
                        }
                        skip = l;
                        break;
                    }
                    l -= 1;
                }
            }
            if skip == 0 {
                let p = if i > 0 && is_hanzi(s[i - 1]) { s[i - 1] } else { 0 };
                let n = if i + 1 < s.len() && is_hanzi(s[i + 1]) { s[i + 1] } else { 0 };
                if let Some((py, t)) = m.char_reading(c, p, n) {
                    syls.push(Syl { py, tone: t, sep: 0, cp: c, tok });
                }
                skip = 1;
            }
            i += skip;
            continue;
        }
        i += 1;
    }
    if syls.is_empty() {
        return String::new();
    }

    apply_sandhi(&mut syls, &m.keys1);

    let mut out = String::new();
    for (k, syl) in syls.iter().enumerate() {
        if k > 0 {
            out.push(' ');
        }
        out.push_str(syl.py);
        let t = if syl.tone == 0 { 5 } else { syl.tone };
        out.push((b'0' + t) as char);
        if syl.sep == 1 {
            out.push_str(" _");
        } else if syl.sep == 2 {
            out.push_str(" ?");
        } else if syl.sep == 3 {
            out.push_str(" !");
        }
    }
    out
}

/// 上游 `call25` 特殊字符表（69 个）：三连上声位于词首/句首时，首字不降为二声。
const SPECIAL25: [u32; 69] = [
    0x4e14, 0x4e3e, 0x4e5f, 0x4e70, 0x4ec5, 0x4f60, 0x517b, 0x5199, 0x51c6, 0x51cf, 0x51e0, 0x526a,
    0x53ea, 0x543b, 0x54ac, 0x54ea, 0x5835, 0x5c82, 0x5f80, 0x5f88, 0x603b, 0x60f3, 0x6211, 0x6253,
    0x626b, 0x627e, 0x628a, 0x62a2, 0x62b9, 0x633a, 0x6342, 0x6361, 0x6446, 0x6492, 0x6539, 0x6574,
    0x67d0, 0x6bcf, 0x6bd4, 0x6c38, 0x6d17, 0x6d8c, 0x6da8, 0x6f14, 0x70b9, 0x70e4, 0x716e, 0x7529,
    0x7728, 0x780d, 0x7ba1, 0x7ed9, 0x800d, 0x8214, 0x8865, 0x8ba8, 0x8bb2, 0x8bf7, 0x8d4f, 0x8d70,
    0x8d76, 0x8dd1, 0x8e29, 0x8eb2, 0x9009, 0x9192, 0x9876, 0x9886, 0x996e,
];

#[inline]
fn special25(cp: u32) -> bool {
    SPECIAL25.binary_search(&cp).is_ok()
}

#[inline]
fn keys1_has(keys1: &[u32], cps: &[u32]) -> bool {
    bsearch_u32(keys1, word_hash(cps)).is_some()
}

const CH_ONE: u32 = 0x4E00;
const CH_BU: u32 = 0x4E0D;

/// 一 前接数词/序数词时不作变调（核心 14 字）。
fn one_prev_skip(cp: u32) -> bool {
    matches!(cp, 0x516B | 0x516D | 0x5341 | 0x5343 | 0x3007 | 0x4E5D | 0x4E8C | 0x4E94 | 0x4EBF | 0x521D | 0x56DB | 0x767E | 0x7B2C | 0x96F6)
}

/// 一 后接数字（计数序列）时不作变调。
fn one_next_skip(cp: u32) -> bool {
    matches!(cp, 0x516B | 0x516D | 0x3007 | 0x4E03 | 0x4E09 | 0x4E5D | 0x4E8C | 0x4E94 | 0x56DB | 0x96F6)
}

/// 后处理变调，与上游 wasm 逐条对应：
/// 1. 逐音节的「一 / 不 / 芝麻」规则（按原字符判定）；
/// 2. 词内上声连读：同一分词编号内按连续三声分段处理；
/// 3. 输出期跨词上声连读：对全句（遇标点断开）的连续三声按 2/3 对切分。
fn apply_sandhi(syls: &mut [Syl], keys1: &[u32]) {
    let n = syls.len();
    if n == 0 {
        return;
    }

    // 1. 一 / 不 / 芝麻
    for k in 0..n {
        if syls[k].sep != 0 || k + 1 >= n {
            continue;
        }
        let cp = syls[k].cp;
        let prev = if k > 0 && syls[k - 1].sep == 0 { syls[k - 1].cp } else { 0 };
        let next = syls[k + 1].cp;
        let nt = syls[k + 1].tone;
        if cp == CH_BU && syls[k].tone == 4 {
            if prev != 0 && prev == next {
                if !(k >= 2 && syls[k - 2].sep == 0 && syls[k - 2].cp == CH_BU) {
                    syls[k].tone = 5;
                    continue;
                }
            }
            if nt == 4 {
                syls[k].tone = 2;
            }
        } else if cp == CH_ONE && syls[k].tone == 1 {
            if prev >= CH_ONE && prev - CH_ONE <= 9 && ((1u32 << (prev - CH_ONE)) & 649) != 0 {
                continue;
            }
            if one_prev_skip(prev) || one_next_skip(next) {
                continue;
            }
            if prev != 0 && prev == next {
                if !(k >= 2 && syls[k - 2].sep == 0 && syls[k - 2].cp == CH_ONE) {
                    syls[k].tone = 5;
                    continue;
                }
            }
            if nt == 4 {
                syls[k].tone = 2;
            } else if (1..=3).contains(&nt) {
                syls[k].tone = 4;
            }
        } else if cp == 33437 && next == 40635 {
            // 芝麻 → ma5
            syls[k + 1].tone = 5;
        }
    }

    // 2. 词内上声连读
    let mut k = 0usize;
    while k < n {
        let g = syls[k].tok;
        let mut count = 0usize;
        loop {
            let next = k + count + 1;
            if next >= n || g == 0 || syls[next].tok != g {
                break;
            }
            if syls[k + count].sep != 0 {
                break;
            }
            count += 1;
        }
        let j = k + count;
        if count + 1 >= 2 {
            let mut p = k;
            while p <= j {
                let mut q = p;
                while q <= j && syls[q].tone == 3 {
                    q += 1;
                }
                if q > j {
                    q = j + 1;
                }
                let l = q - p;
                if l == 2 {
                    syls[p].tone = 2;
                } else if l == 3 {
                    let pair1 = keys1_has(keys1, &[syls[p].cp, syls[p + 1].cp]);
                    let pair2 = keys1_has(keys1, &[syls[p + 1].cp, syls[p + 2].cp]);
                    if !(!pair1 && pair2) {
                        if pair1 || !special25(syls[p].cp) {
                            syls[p].tone = 2;
                        }
                        syls[p + 1].tone = 2;
                    }
                } else if l >= 4 {
                    let mut m = p;
                    while m + 1 < q {
                        syls[m].tone = 2;
                        m += 2;
                    }
                }
                p = if q == p { p + 1 } else { q };
            }
        }
        k = j + 1;
    }

    // 3. 输出期跨词上声连读（遇标点断开；连续三声按 3 字一组或 2 字一组处理）
    let mut i = 0usize;
    while i < n {
        let mut j = i;
        while j < n {
            if syls[j].tone != 3 {
                break;
            }
            let sep = syls[j].sep;
            j += 1;
            if sep != 0 {
                break;
            }
        }
        let mut p = i;
        while j >= p + 2 {
            let l = j - p;
            if l == 3 {
                if !special25(syls[p].cp) {
                    syls[p].tone = 2;
                }
                syls[p + 1].tone = 2;
                p += 3;
            } else {
                syls[p].tone = 2;
                p += 2;
            }
        }
        i = if j == i { i + 1 } else { j };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g2p_basic_phrase_and_sandhi() {
        let g = G2p::new().expect("G2P 模型加载");
        assert_eq!(g.convert("你好"), "ni2 hao3");
        assert_eq!(g.convert("银行"), "yin2 hang2");
        assert_eq!(g.convert("长大了"), "zhang3 da4 le5");
        assert_eq!(g.convert("重庆"), "chong2 qing4");
        assert_eq!(g.convert("音乐"), "yin1 yue4");
        assert_eq!(g.convert("100%"), "bai3 fen1 zhi1 yi1 bai3");
        assert_eq!(g.convert("2026年"), "er4 ling2 er4 liu4 nian2");
        assert_eq!(g.convert("TTS"), "ti4 ti4 ai4 si5");
        assert_eq!(g.convert("一只猫"), "yi4 zhi1 mao1");
        assert_eq!(g.convert("150"), "yi1 bai2 wu3 shi2");
        assert_eq!(g.convert("一个"), "yi2 ge4");
        assert_eq!(g.convert("不对"), "bu2 dui4");
        assert_eq!(g.convert("早上好，今天天气真不错。"), "zao3 shang5 hao3 _ jin1 tian1 tian1 qi4 zhen1 bu2 cuo4 _");
        let p = g.convert("了解");
        assert_eq!(p, "liao2 jie3");
    }
}

