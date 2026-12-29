//! 内置汉英双向词典：单份主表 + 双向索引，deflate 压缩后随 exe 内嵌。
//!
//! 数据文件由 `tools/wanx-shot/scripts/build_dict.py` 从 CC-CEDICT + 英文 IPA 词表生成，
//! 运行时仅解压一次并常驻约 1 MB 文本与索引，不引入 SQLite 或外部分词库。

use pinyin::ToPinyin;
use std::io::Read;

const MAGIC_V1: &[u8; 5] = b"WXDT1";
const MAGIC_V2: &[u8; 5] = b"WXDT2";
/// WXDT3 在 WXDT2 基础上追加「英文词 → 中文释义」反向索引表。
const MAGIC: &[u8; 5] = b"WXDT3";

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
    /// 逐词音标表文本：`word\tipa\n`，按 word 升序。
    ipa_text: String,
    /// 音标表每行在 `ipa_text` 中的起始偏移与长度。
    ipa_lines: Vec<(u32, u32)>,
    /// 英→中反向索引文本：`en_key\tzh1,zh2,...\n`，按 en_key 升序。
    rev_text: String,
    /// 反向索引每行在 `rev_text` 中的起始偏移与长度。
    rev_lines: Vec<(u32, u32)>,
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
            ipa_text: String::new(),
            ipa_lines: Vec::new(),
            rev_text: String::new(),
            rev_lines: Vec::new(),
        }
    }

    pub fn from_compressed(data: &[u8]) -> Result<Self, String> {
        if data.len() < 13
            || (&data[..5] != MAGIC && &data[..5] != MAGIC_V2 && &data[..5] != MAGIC_V1)
        {
            return Err("词典文件头无效".into());
        }
        let has_ipa_table = &data[..5] == MAGIC || &data[..5] == MAGIC_V2;
        let has_rev_table = &data[..5] == MAGIC;
        let n = u32::from_le_bytes(data[5..9].try_into().unwrap()) as usize;
        let raw_len = u32::from_le_bytes(data[9..13].try_into().unwrap()) as usize;
        let mut raw = Vec::with_capacity(raw_len);
        flate2::read::DeflateDecoder::new(&data[13..])
            .read_to_end(&mut raw)
            .map_err(|e| format!("词典解压失败：{e}"))?;
        let text_len_pos = n * 8;
        let text_start = text_len_pos + 4;
        let text_len =
            u32::from_le_bytes(raw[text_len_pos..text_start].try_into().unwrap()) as usize;
        let text_end = text_start + text_len;
        let zh_pos = text_end;
        let en_pos = zh_pos + n * 4;
        let end = en_pos + n * 4;
        if raw.len() < end || end > raw_len {
            return Err("词典数据长度异常".into());
        }
        // WXDT2 追加逐词音标表：u32 ipa_n + ipa_lines[ipa_n*8] + u32 ipa_text_len + ipa_text。
        let mut ipa_text = String::new();
        let mut ipa_lines: Vec<(u32, u32)> = Vec::new();
        let mut pos = end;
        if has_ipa_table {
            if pos + 4 > raw.len() {
                return Err("词典音标表长度异常".into());
            }
            let ipa_n = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            let lines_end = pos + ipa_n * 8;
            if lines_end + 4 > raw.len() || lines_end + 4 > raw_len {
                return Err("词典音标表索引异常".into());
            }
            let mut ipa_raw_lines = Vec::with_capacity(ipa_n);
            for i in 0..ipa_n {
                let p = pos + i * 8;
                let off = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as usize;
                let len = u32::from_le_bytes(raw[p + 4..p + 8].try_into().unwrap()) as usize;
                ipa_raw_lines.push((off, len));
            }
            pos = lines_end;
            let ipa_text_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            let ipa_end = pos + ipa_text_len;
            if ipa_end > raw.len() || ipa_end > raw_len {
                return Err("词典音标表数据长度异常".into());
            }
            ipa_text = String::from_utf8(raw[pos..ipa_end].to_vec())
                .map_err(|_| "词典音标表 UTF-8 无效".to_string())?;
            let mut start = 0usize;
            for (off, len) in ipa_raw_lines {
                if off != start || off + len > ipa_text.len() {
                    return Err("词典音标表行偏移异常".into());
                }
                ipa_lines.push((off as u32, len as u32));
                start = off + len;
            }
            pos = ipa_end;
        }
        // WXDT3 追加英→中反向索引表：u32 rev_n + rev_lines[rev_n*8] + u32 rev_text_len + rev_text。
        let mut rev_text = String::new();
        let mut rev_lines: Vec<(u32, u32)> = Vec::new();
        if has_rev_table {
            if pos + 4 > raw.len() {
                return Err("词典反向索引长度异常".into());
            }
            let rev_n = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            let lines_end = pos + rev_n * 8;
            if lines_end + 4 > raw.len() || lines_end + 4 > raw_len {
                return Err("词典反向索引索引异常".into());
            }
            let mut rev_raw_lines = Vec::with_capacity(rev_n);
            for i in 0..rev_n {
                let p = pos + i * 8;
                let off = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as usize;
                let len = u32::from_le_bytes(raw[p + 4..p + 8].try_into().unwrap()) as usize;
                rev_raw_lines.push((off, len));
            }
            pos = lines_end;
            let rev_text_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            let rev_end = pos + rev_text_len;
            if rev_end > raw.len() || rev_end > raw_len {
                return Err("词典反向索引数据长度异常".into());
            }
            rev_text = String::from_utf8(raw[pos..rev_end].to_vec())
                .map_err(|_| "词典反向索引 UTF-8 无效".to_string())?;
            let mut start = 0usize;
            for (off, len) in rev_raw_lines {
                if off != start || off + len > rev_text.len() {
                    return Err("词典反向索引行偏移异常".into());
                }
                rev_lines.push((off as u32, len as u32));
                start = off + len;
            }
            pos = rev_end;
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
            ipa_text,
            ipa_lines,
            rev_text,
            rev_lines,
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
            let max_len = 8.min(chars.len() - i);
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

    fn rev_line(&self, idx: usize) -> &str {
        let (off, len) = self.rev_lines[idx];
        &self.rev_text[off as usize..(off + len) as usize]
    }

    /// 在英→中反向索引中按英文词 / 短语精确查找中文释义列表。
    fn lookup_en_rev(&self, key: &str) -> Option<Vec<String>> {
        if self.rev_lines.is_empty() {
            return None;
        }
        let idx = self
            .rev_lines
            .binary_search_by(|&(off, len)| {
                let line = &self.rev_text[off as usize..(off + len) as usize];
                line.split('\t').next().unwrap_or("").cmp(key)
            })
            .ok()?;
        let zh_list = self.rev_line(idx as usize).split('\t').nth(1).unwrap_or("");
        let out: Vec<String> = zh_list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if out.is_empty() { None } else { Some(out) }
    }

    /// 英→汉：常见英文词 / 短语优先从反向索引直出中文释义，再合并主表精确命中；
    /// 未命中整串时按单词拆分查询，使常见短语也能直接出结果而不走模型。
    pub fn lookup_en(&self, input: &str) -> Option<Vec<Entry>> {
        if self.is_empty() {
            return None;
        }
        let s = input.trim();
        if s.is_empty() || !s.chars().any(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        let lower = s.to_ascii_lowercase();
        let raw_words: Vec<&str> = s
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'' && c != '-')
            .filter(|w| !w.is_empty())
            .collect();
        if raw_words.is_empty() {
            return None;
        }
        let whole_hit = self.lookup_en_rev(&lower).is_some() || !self.en_equals(&lower).is_empty();
        let units: Vec<&str> = if whole_hit || raw_words.len() > 4 {
            vec![s]
        } else {
            raw_words
        };
        let mut found: Vec<Entry> = Vec::new();
        for unit in units {
            let key = unit.to_ascii_lowercase();
            let mut zhs = self.lookup_en_rev(&key).unwrap_or_default();
            for r in self.en_equals(&key) {
                let zh = self.line(r as usize).zh;
                if !zhs.contains(&zh) {
                    zhs.push(zh);
                }
            }
            if zhs.is_empty() {
                continue;
            }
            let ipa = self.ipa_for(&key).unwrap_or_default();
            for zh in zhs {
                if !found.iter().any(|x| x.zh == zh && x.en == unit) {
                    found.push(Entry {
                        zh,
                        en: unit.to_string(),
                        ipa: ipa.clone(),
                    });
                }
            }
        }
        if found.is_empty() { None } else { Some(found) }
    }

    fn ipa_line(&self, idx: usize) -> &str {
        let (off, len) = self.ipa_lines[idx];
        &self.ipa_text[off as usize..(off + len) as usize]
    }

    /// 在逐词音标表中按英文单词精确查找音标（表内行按单词升序排列）。
    fn lookup_ipa_word(&self, word: &str) -> Option<&str> {
        if self.ipa_lines.is_empty() {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = self.ipa_lines.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            let key = self.ipa_line(mid).split('\t').next().unwrap_or("");
            match key.cmp(word) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    return self
                        .ipa_line(mid)
                        .split('\t')
                        .nth(1)
                        .map(|s| s.trim_end_matches('\n'))
                        .filter(|s| !s.is_empty());
                }
            }
        }
        None
    }

    /// 查询某个英文单词 / 短语的音标（供发音与显示复用）。
    /// 优先查逐词音标表；短语按各英文单词音标拼接；最后回退到同英文词条自带音标。
    pub fn ipa_for(&self, word: &str) -> Option<String> {
        let lower = word.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        if let Some(ipa) = self.lookup_ipa_word(&lower) {
            return Some(ipa.to_string());
        }
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'' && c != '-')
            .filter(|w| !w.is_empty())
            .collect();
        if words.len() > 1 {
            let pieces: Vec<&str> = words
                .iter()
                .filter_map(|w| self.lookup_ipa_word(w))
                .collect();
            if !pieces.is_empty() {
                return Some(pieces.join(" "));
            }
        }
        let rows = self.en_equals(&lower);
        rows.into_iter().find_map(|r| {
            let e = self.line(r as usize);
            if e.ipa.is_empty() { None } else { Some(e.ipa) }
        })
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
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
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
        assert!(d.len() > 100_000, "词典词条过少：{}", d.len());
        let zh = d.lookup_zh("你好");
        assert!(zh.is_some(), "汉→英未命中「你好」");
        assert!(
            zh.unwrap()
                .iter()
                .any(|e| e.en.to_ascii_lowercase().contains("hello"))
        );
        let en = d.lookup_en("hello");
        assert!(en.is_some(), "英→汉未命中 hello");
        assert!(en.unwrap().iter().any(|e| e.zh.contains("你好")));
        // 扩充后应包含常用四字词与较长专有名词
        assert!(d.lookup_zh("人工智能").is_some(), "应包含「人工智能」");
        assert!(d.lookup_zh("画蛇添足").is_some(), "应包含成语「画蛇添足」");
        // 逐词音标表：应返回完整音标，而非词表首个音素；词典无独立英文词条时也可查到。
        let hello = d.ipa_for("hello").expect("hello 应有音标");
        assert!(
            hello.chars().count() >= 3,
            "hello 音标应为完整音标：{hello}"
        );
        let tool = d.ipa_for("tool").expect("逐词音标表应包含 tool");
        assert!(
            tool.chars().count() >= 2 && tool.contains('u'),
            "tool 音标应为完整音标：{tool}"
        );
        let phrase = d.ipa_for("thank you").expect("短语应按英文词拼接音标");
        assert!(
            phrase.split_whitespace().count() >= 2,
            "短语音标应包含各英文词：{phrase}"
        );
        assert!(d.ipa_for("").is_none());
        assert!(d.ipa_for("zzzzqq").is_none());
    }

    /// 内置词典的英文释义不应混入中文：CC-CEDICT 的 variant of 家具等注释应被清理或解析。
    #[test]
    fn embedded_english_glosses_are_pure_english() {
        let d = Dictionary::embedded();
        let mut with_cjk = Vec::new();
        for i in 0..d.len() {
            let e = d.line(i);
            if e.en.chars().any(is_cjk) {
                with_cjk.push(format!("{} => {}", e.zh, e.en));
            }
        }
        assert!(
            with_cjk.is_empty(),
            "英文释义混入中文（{} 条）：{:?}",
            with_cjk.len(),
            &with_cjk[..with_cjk.len().min(10)]
        );
        // 异体字词条借用目标词条英文，例如「傢具」->「家具」-> furniture。
        let jiaju = d.lookup_zh("傢具").expect("「傢具」应命中词典");
        assert!(
            jiaju.iter().all(|e| e.en == "furniture"),
            "「傢具」英文应解析为 furniture：{jiaju:?}"
        );
        let tool = d.lookup_zh("工具").expect("「工具」应命中词典");
        assert!(tool.iter().any(|e| e.en.contains("tool")));
    }

    #[test]
    fn gloss_clipping_keeps_whole_sense_and_english_to_not_hit_wrong_words() {
        let d = Dictionary::embedded();
        let si = d.lookup_zh("死").expect("「死」应命中词典");
        assert!(
            si.iter().any(|e| e.en.starts_with("to die")),
            "「死」英文应为 to die 等完整义项：{si:?}"
        );
        let fu = d.lookup_zh("浮").expect("「浮」应命中词典");
        assert!(
            fu.iter().any(|e| e.en.starts_with("to float")),
            "「浮」英文应为 to float 等完整义项：{fu:?}"
        );
        let to = d.lookup_en("to");
        assert!(
            to.as_ref()
                .map(|es| !es.iter().any(|e| e.zh == "死" || e.zh == "浮"))
                .unwrap_or(true),
            "查 'to' 不应误命中「死」「浮」：{to:?}"
        );
        assert!(
            (0..d.len()).all(|i| d.line(i).en != "to"),
            "词典不应存在被截断为单个虚词 'to' 的释义"
        );
    }

    #[test]
    fn reverse_index_covers_common_english_words() {
        let d = Dictionary::embedded();
        let cases = [
            ("to", &["到", "向", "往"][..]),
            ("the", &["这", "那"][..]),
            ("of", &["的", "属于"][..]),
            ("hello", &["你好"][..]),
            ("thank you", &["谢谢"][..]),
            ("tool", &["工具"][..]),
            ("water", &["水"][..]),
            ("run", &["跑"][..]),
            ("eat", &["吃"][..]),
            ("apple", &["苹果"][..]),
            ("book", &["书"][..]),
            ("computer", &["电脑"][..]),
            ("China", &["中国"][..]),
            ("thank", &["谢谢"][..]),
            ("sorry", &["对不起"][..]),
            ("airport", &["机场"][..]),
        ];
        for (word, expected) in cases {
            let got = d
                .lookup_en(word)
                .unwrap_or_else(|| panic!("常见词 {word} 应直出词典"));
            for zh in expected {
                assert!(
                    got.iter().any(|e| e.zh == *zh),
                    "{word} 的中文释义应包含「{zh}」，实际：{got:?}"
                );
            }
            assert!(
                got.iter().all(|e| e.en.eq_ignore_ascii_case(word)),
                "{word} 的英文标题应与查询词一致"
            );
        }
        let to = d.lookup_en("to").unwrap();
        assert!(
            !to.iter().any(|e| e.zh == "死" || e.zh == "浮"),
            "to 不应命中「死」「浮」"
        );
        assert!(d.lookup_en("zzzzqqxy").is_none(), "未知词不应命中词典");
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
            sim.iter().all(|w| w
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '\'' || c == '-')),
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
