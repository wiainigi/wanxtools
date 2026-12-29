//! 内置极轻汉英双向词典：单份主表 + 双向索引，deflate 压缩后随 exe 内嵌。
//!
//! 数据文件由 `tools/wanx-shot/scripts/build_dict.py` 从 CC-CEDICT + 英文 IPA 词表生成，
//! 运行时仅解压一次并常驻约 1 MB 文本与索引，不引入 SQLite 或外部分词库。

use pinyin::ToPinyin;
use std::io::Read;

const MAGIC: &[u8; 5] = b"WXDT1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub zh: String,
    pub en: String,
    pub ipa: String,
}

pub struct Dictionary {
    /// 主表文本：`zh\ten\tipa\n` 逐行排列。
    text: String,
    /// 每行在 `text` 中的起始偏移与长度。
    lines: Vec<(u32, u32)>,
    /// 按中文词排序的行号。
    zh_sorted: Vec<u32>,
    /// 按英文词（小写）排序的行号。
    en_sorted: Vec<u32>,
}

impl Dictionary {
    /// 加载内嵌词典（一次性解压与建索引）。
    pub fn embedded() -> Self {
        let compressed = include_bytes!("../assets/dict.bin");
        Self::from_compressed(compressed).unwrap_or_else(|e| {
            eprintln!("[WanxTools] 内置词典加载失败：{e}");
            Self::empty()
        })
    }

    pub fn empty() -> Self {
        Self {
            text: String::new(),
            lines: Vec::new(),
            zh_sorted: Vec::new(),
            en_sorted: Vec::new(),
        }
    }

    pub fn from_compressed(data: &[u8]) -> Result<Self, String> {
        if data.len() < 13 || &data[..5] != MAGIC {
            return Err("词典文件头无效".into());
        }
        let n = u32::from_le_bytes(data[5..9].try_into().unwrap()) as usize;
        let raw_len = u32::from_le_bytes(data[9..13].try_into().unwrap()) as usize;
        let mut raw = Vec::with_capacity(raw_len);
        flate2::read::DeflateDecoder::new(&data[13..])
            .read_to_end(&mut raw)
            .map_err(|e| format!("词典解压失败：{e}"))?;
        let text_len_pos = n * 8;
        let text_start = text_len_pos + 4;
        let text_len = u32::from_le_bytes(raw[text_len_pos..text_start].try_into().unwrap()) as usize;
        let text_end = text_start + text_len;
        let zh_pos = text_end;
        let en_pos = zh_pos + n * 4;
        let end = en_pos + n * 4;
        if raw.len() < end || end > raw_len {
            return Err("词典数据长度异常".into());
        }
        let text = String::from_utf8(raw[text_start..text_end].to_vec())
            .map_err(|_| "词典 UTF-8 无效".to_string())?;
        let mut lines = Vec::with_capacity(n);
        let mut start = 0usize;
        for i in 0..n {
            let p = i * 8;
            let off = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(raw[p + 4..p + 8].try_into().unwrap()) as usize;
            if off != start || off + len > text.len() {
                return Err("词典行偏移异常".into());
            }
            lines.push((off as u32, len as u32));
            start = off + len;
        }
        let mut zh_sorted = Vec::with_capacity(n);
        let mut en_sorted = Vec::with_capacity(n);
        for i in 0..n {
            let p = zh_pos + i * 4;
            zh_sorted.push(u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()));
            let p = en_pos + i * 4;
            en_sorted.push(u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()));
        }
        Ok(Self {
            text,
            lines,
            zh_sorted,
            en_sorted,
        })
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn line(&self, idx: usize) -> Entry {
        let (off, len) = self.lines[idx];
        let s = &self.text[off as usize..(off + len) as usize];
        let mut it = s.split('\t');
        let zh = it.next().unwrap_or("");
        let en = it.next().unwrap_or("");
        let ipa = it.next().unwrap_or("").trim_end_matches('\n');
        Entry {
            zh: zh.to_string(),
            en: en.to_string(),
            ipa: ipa.to_string(),
        }
    }

    fn zh_key(&self, idx: usize) -> &str {
        let (off, len) = self.lines[idx];
        let s = &self.text[off as usize..(off + len) as usize];
        s.split('\t').next().unwrap_or("")
    }

    fn en_key(&self, idx: usize) -> &str {
        let (off, len) = self.lines[idx];
        let s = &self.text[off as usize..(off + len) as usize];
        s.split('\t').nth(1).unwrap_or("")
    }

    /// 汉→英：最大匹配分词并汇总各词条英文释义。
    pub fn lookup_zh(&self, input: &str) -> Option<Vec<Entry>> {
        if self.is_empty() {
            return None;
        }
        let s = input.trim();
        if s.is_empty() || !s.chars().any(is_cjk) {
            return None;
        }
        let chars: Vec<char> = s.chars().collect();
        let mut found: Vec<Entry> = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            if !is_cjk(chars[i]) {
                i += 1;
                continue;
            }
            let max_len = 6.min(chars.len() - i);
            let mut hit = None;
            for l in (1..=max_len).rev() {
                let word: String = chars[i..i + l].iter().collect();
                let rows = self.zh_equals(&word);
                if !rows.is_empty() {
                    hit = Some((l, rows));
                    break;
                }
            }
            if let Some((l, rows)) = hit {
                for r in rows {
                    let e = self.line(r as usize);
                    if !found.iter().any(|x| x.zh == e.zh && x.en == e.en) {
                        found.push(e);
                    }
                }
                i += l;
            } else {
                i += 1;
            }
        }
        if found.is_empty() { None } else { Some(found) }
    }

    /// 英→汉：按英文词（含多词短语）精确查表。
    pub fn lookup_en(&self, input: &str) -> Option<Vec<Entry>> {
        if self.is_empty() {
            return None;
        }
        let s = input.trim();
        if s.is_empty() || !s.chars().any(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        let lower = s.to_ascii_lowercase();
        // 先尝试整句/短语匹配，再按单词匹配。
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'' && c != '-')
            .filter(|w| !w.is_empty())
            .collect();
        if words.is_empty() {
            return None;
        }
        let mut found: Vec<Entry> = Vec::new();
        for span in (1..=words.len().min(4)).rev() {
            for start in 0..=words.len() - span {
                let phrase = words[start..start + span].join(" ");
                let rows = self.en_equals(&phrase);
                for r in rows {
                    let e = self.line(r as usize);
                    if !found.iter().any(|x| x.zh == e.zh && x.en == e.en) {
                        found.push(e);
                    }
                }
            }
            if !found.is_empty() {
                return Some(found);
            }
        }
        None
    }

    /// 查询某个英文单词的音标（供发音与显示复用）。
    pub fn ipa_for(&self, word: &str) -> Option<&str> {
        let lower = word.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        let rows = self.en_equals(&lower);
        rows.into_iter()
            .find_map(|r| {
                let (off, len) = self.lines[r as usize];
                let s = &self.text[off as usize..(off + len) as usize];
                s.split('\t').nth(2).map(|p| p.trim_end_matches('\n'))
            })
            .filter(|s| !s.is_empty())
    }

    fn zh_equals(&self, key: &str) -> Vec<u32> {
        let idx = self
            .zh_sorted
            .binary_search_by(|&r| self.zh_key(r as usize).cmp(key));
        match idx {
            Ok(i) => {
                let mut lo = i;
                let mut hi = i;
                while lo > 0 && self.zh_key(self.zh_sorted[lo - 1] as usize) == key {
                    lo -= 1;
                }
                while hi + 1 < self.zh_sorted.len()
                    && self.zh_key(self.zh_sorted[hi + 1] as usize) == key
                {
                    hi += 1;
                }
                self.zh_sorted[lo..=hi].to_vec()
            }
            Err(_) => Vec::new(),
        }
    }

    fn en_equals(&self, key: &str) -> Vec<u32> {
        let idx = self.en_sorted.binary_search_by(|&r| {
            let k = self.en_key(r as usize).to_ascii_lowercase();
            k.as_str().cmp(key)
        });
        match idx {
            Ok(i) => {
                let mut lo = i;
                let mut hi = i;
                while lo > 0
                    && self
                        .en_key(self.en_sorted[lo - 1] as usize)
                        .to_ascii_lowercase()
                        == key
                {
                    lo -= 1;
                }
                while hi + 1 < self.en_sorted.len()
                    && self
                        .en_key(self.en_sorted[hi + 1] as usize)
                        .to_ascii_lowercase()
                        == key
                {
                    hi += 1;
                }
                self.en_sorted[lo..=hi].to_vec()
            }
            Err(_) => Vec::new(),
        }
    }

    /// 英文近似单词：编辑距离不超过 2（短词不超过 1）或互为前缀，按相似度排序，
    /// 最多返回 `limit` 个；`exclude` 中的词（已全匹配的单词）不重复出现。
    pub fn similar_en(&self, word: &str, exclude: &[String], limit: usize) -> Vec<String> {
        if self.is_empty() || limit == 0 {
            return Vec::new();
        }
        let key = word.trim().to_ascii_lowercase();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '\'' || c == '-')
        {
            return Vec::new();
        }
        let key_len = key.chars().count();
        let exclude_lower: Vec<String> = exclude
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut scored: Vec<(u32, String)> = Vec::new();
        for i in 0..self.lines.len() {
            let raw = self.en_key(i);
            if raw.is_empty()
                || raw.contains(' ')
                || !raw
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '\'' || c == '-')
            {
                continue;
            }
            let lower = raw.to_ascii_lowercase();
            if lower == key || exclude_lower.iter().any(|e| e == &lower) {
                continue;
            }
            let cand_len = lower.chars().count();
            let len_diff = cand_len.abs_diff(key_len);
            if len_diff > 2 {
                continue;
            }
            let dist = edit_distance(&lower, &key);
            let max_dist = if key_len <= 3 { 1 } else { 2 };
            let prefix = lower.starts_with(&key) || key.starts_with(&lower);
            if dist > max_dist && !(prefix && len_diff <= 2) {
                continue;
            }
            if !seen.insert(lower.clone()) {
                continue;
            }
            // 编辑距离优先，其次长度差；前缀匹配略加权，避免近形词被无关词挤掉。
            let score = dist * 10 + len_diff as u32 + if prefix { 0 } else { 4 };
            scored.push((score, lower));
        }
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().take(limit).map(|(_, w)| w).collect()
    }

    /// 中文近似词：仅针对单个中文词，返回字形相近（编辑距离 ≤ 1 或同首字且长度差 ≤ 1）
    /// 的词条，最多 `limit` 个。
    pub fn similar_zh(&self, word: &str, exclude: &[String], limit: usize) -> Vec<String> {
        if self.is_empty() || limit == 0 {
            return Vec::new();
        }
        let key = word.trim();
        let key_len = key.chars().count();
        if key.is_empty() || key_len > 6 || !key.chars().all(is_cjk) {
            return Vec::new();
        }
        let exclude_set: std::collections::HashSet<&str> =
            exclude.iter().map(|s| s.trim()).collect();
        let mut seen = std::collections::HashSet::new();
        let mut scored: Vec<(u32, String)> = Vec::new();
        for i in 0..self.lines.len() {
            let cand = self.zh_key(i);
            let cand_len = cand.chars().count();
            if cand_len == 0 || cand_len.abs_diff(key_len) > 1 {
                continue;
            }
            if cand == key || exclude_set.contains(cand) {
                continue;
            }
            if !cand.chars().all(is_cjk) {
                continue;
            }
            let same_first = cand.chars().next() == key.chars().next();
            let dist = edit_distance(cand, key);
            if dist > 1 && !same_first {
                continue;
            }
            if !seen.insert(cand.to_string()) {
                continue;
            }
            let score = dist * 10 + cand_len.abs_diff(key_len) as u32;
            scored.push((score, cand.to_string()));
        }
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().take(limit).map(|(_, w)| w).collect()
    }
}

/// 按 Unicode 字符计算的编辑距离（用于近似单词 / 近似词匹配）。
fn edit_distance(a: &str, b: &str) -> u32 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len() as u32;
    }
    if b.is_empty() {
        return a.len() as u32;
    }
    let mut prev: Vec<u32> = (0..=b.len() as u32).collect();
    let mut cur = vec![0u32; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i as u32 + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1)
                .min(cur[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

pub fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

/// 汉字逐字转带声调拼音；非汉字原样保留。
pub fn to_pinyin_display(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if is_cjk(ch) {
            if let Some(p) = ch.to_pinyin() {
                out.push_str(p.with_tone());
                out.push(' ');
            } else {
                out.push(ch);
            }
        } else if !ch.is_whitespace() {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_dictionary_loads_and_bidirectional_lookup() {
        let d = Dictionary::embedded();
        assert!(d.len() > 1000, "词典词条过少：{}", d.len());
        let zh = d.lookup_zh("你好");
        assert!(zh.is_some(), "汉→英未命中「你好」");
        assert!(zh.unwrap().iter().any(|e| e.en.to_ascii_lowercase().contains("hello")));
        let en = d.lookup_en("hello");
        assert!(en.is_some(), "英→汉未命中 hello");
        assert!(en.unwrap().iter().any(|e| e.zh.contains("你好")));
    }

    #[test]
    fn pinyin_has_tones() {
        assert_eq!(to_pinyin_display("你好"), "nǐ hǎo");
        assert_eq!(to_pinyin_display("中国"), "zhōng guó");
    }

    #[test]
    fn similar_words_are_bounded_and_exclude_exact_match() {
        let d = Dictionary::embedded();
        let sim = d.similar_en("hello", &["hello".to_string()], 6);
        assert!(!sim.is_empty(), "hello 应有近似单词");
        assert!(sim.len() <= 6, "最多 6 个：{sim:?}");
        assert!(sim.iter().all(|w| w != "hello"), "不包含全匹配单词本身");
        assert!(
            sim.iter().all(|w| w.chars().all(|c| c.is_ascii_alphabetic() || c == '\'' || c == '-')),
            "近似单词为单个英文单词：{sim:?}"
        );
        // 短语不返回近似单词
        assert!(d.similar_en("hello world", &[], 6).is_empty());
        // 中文近似词
        let zh = d.similar_zh("你好", &["你好".to_string()], 6);
        assert!(zh.len() <= 6);
        assert!(zh.iter().all(|w| w != "你好"));
    }
}
