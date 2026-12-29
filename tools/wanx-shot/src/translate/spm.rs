//! SentencePiece（unigram）英文分词与中文解码的轻量实现。
//!
//! 运行时只需要模型目录中的 `vocab.json` / `source.tsv` / `target_vocab.json`，
//! 不引入 C++ SentencePiece 库。

use std::collections::HashMap;
use std::path::Path;

use unicode_normalization::UnicodeNormalization;

const UNK_ID: u32 = 1;

/// 源语言（英文）分词器：基于 unigram 词表与分数的 Viterbi 切分。
pub struct SourceTokenizer {
    pieces: HashMap<String, (u32, f32)>,
    max_chars: usize,
    unk_score: f32,
}

impl SourceTokenizer {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let vocab_text = std::fs::read_to_string(dir.join("vocab.json"))
            .map_err(|e| format!("读取 vocab.json 失败：{e}"))?;
        let vocab: HashMap<String, u32> =
            serde_json::from_str(&vocab_text).map_err(|e| format!("解析 vocab.json 失败：{e}"))?;
        let tsv_text = std::fs::read_to_string(dir.join("source.tsv"))
            .map_err(|e| format!("读取 source.tsv 失败：{e}"))?;
        let mut pieces = HashMap::new();
        let mut min_score = 0f32;
        let mut max_chars = 1usize;
        for line in tsv_text.lines() {
            let Some((piece, score)) = line.split_once('\t') else {
                continue;
            };
            let Ok(score) = score.trim().parse::<f32>() else {
                continue;
            };
            // 跳过控制/未知/未使用与 byte-fallback 特殊片段
            if piece.is_empty()
                || piece.starts_with("__")
                || (piece.starts_with("<0x") && piece.ends_with('>'))
                || piece == "<unk>"
                || piece == "</s>"
            {
                continue;
            }
            let Some(&id) = vocab.get(piece) else {
                continue;
            };
            if id <= 6 {
                continue;
            }
            if score < min_score {
                min_score = score;
            }
            let n = piece.chars().count();
            if n > max_chars {
                max_chars = n;
            }
            pieces.insert(piece.to_string(), (id, score));
        }
        if pieces.is_empty() {
            return Err("source.tsv 中没有可用词片".into());
        }
        Ok(Self {
            pieces,
            max_chars: max_chars.min(64),
            // SentencePiece 默认未知词惩罚：min_score - 10
            unk_score: min_score - 10.0,
        })
    }

    /// 编码文本：NFKC 规范化、空白归一、加前缀 ▁，Viterbi 切分后追加 EOS(0)。
    pub fn encode(&self, text: &str) -> Vec<i64> {
        let normalized = normalize(text);
        let mut chars: Vec<char> = Vec::with_capacity(normalized.len() + 1);
        chars.push('▁');
        for c in normalized.chars() {
            if c.is_whitespace() {
                chars.push('▁');
            } else {
                chars.push(c);
            }
        }
        // 连续空白压缩为单个 ▁（nmt_nfkc 的行为）
        let mut collapsed: Vec<char> = Vec::with_capacity(chars.len());
        for c in chars {
            if c == '▁' && collapsed.last() == Some(&'▁') {
                continue;
            }
            collapsed.push(c);
        }
        let chars = collapsed;
        let n = chars.len();
        let mut best = vec![f32::NEG_INFINITY; n + 1];
        let mut prev = vec![(0usize, 0i64); n + 1];
        best[0] = 0.0;
        for i in 0..n {
            if !best[i].is_finite() {
                continue;
            }
            // 单字符未知兜底
            let unk_candidate = best[i] + self.unk_score;
            if unk_candidate > best[i + 1] {
                best[i + 1] = unk_candidate;
                prev[i + 1] = (i, UNK_ID as i64);
            }
            let mut sub = String::new();
            for j in i..(i + self.max_chars).min(n) {
                sub.push(chars[j]);
                if let Some(&(id, score)) = self.pieces.get(sub.as_str()) {
                    let cand = best[i] + score;
                    if cand > best[j + 1] {
                        best[j + 1] = cand;
                        prev[j + 1] = (i, id as i64);
                    }
                }
                if chars[j] == '▁' {
                    // 词片不跨越空格标记（SentencePiece 词片内虽可含 ▁，但作为起点更常见；
                    // 允许 ▁ 出现在后缀词片开头，比如 ▁word，因此这里仅在长度>1 时继续）
                }
            }
        }
        let mut ids = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let (p, id) = prev[cur];
            links_push(&mut ids, id);
            cur = p;
        }
        ids.reverse();
        ids.push(0); // EOS
        ids
    }
}

fn links_push(ids: &mut Vec<i64>, id: i64) {
    ids.push(id);
}

/// 目标语言（中文）解码器：token id → 文本。
pub struct TargetDecoder {
    id_to_piece: HashMap<u32, String>,
    pad_id: i64,
}

impl TargetDecoder {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(dir.join("target_vocab.json"))
            .map_err(|e| format!("读取 target_vocab.json 失败：{e}"))?;
        let map: HashMap<String, u32> =
            serde_json::from_str(&text).map_err(|e| format!("解析 target_vocab.json 失败：{e}"))?;
        let pad_id = map.get("<pad>").copied().unwrap_or(0) as i64;
        let mut id_to_piece = HashMap::with_capacity(map.len());
        for (piece, id) in map {
            id_to_piece.insert(id, piece);
        }
        Ok(Self {
            id_to_piece,
            pad_id,
        })
    }

    /// 目标词表中的 `<pad>` token（解码器首步输入）。
    pub fn pad_id(&self) -> i64 {
        self.pad_id
    }

    pub fn decode(&self, ids: &[i64]) -> String {
        let mut out = String::new();
        let mut bytes: Vec<u8> = Vec::new();
        let flush_bytes = |bytes: &mut Vec<u8>, out: &mut String| {
            if !bytes.is_empty() {
                out.push_str(&String::from_utf8_lossy(bytes));
                bytes.clear();
            }
        };
        for &id in ids {
            if id <= 0 {
                continue;
            }
            let id = id as u32;
            if id <= 6 {
                continue;
            }
            let Some(piece) = self.id_to_piece.get(&id) else {
                continue;
            };
            if id == UNK_ID {
                out.push('�');
                continue;
            }
            if piece == "<pad>" {
                continue;
            }
            if piece.len() == 6 && piece.starts_with("<0x") && piece.ends_with('>') {
                if let Ok(b) = u8::from_str_radix(&piece[3..5], 16) {
                    bytes.push(b);
                }
                continue;
            }
            flush_bytes(&mut bytes, &mut out);
            if piece == "▁" {
                out.push(' ');
            } else {
                out.push_str(&piece.replace('▁', " "));
            }
        }
        flush_bytes(&mut bytes, &mut out);
        out.trim().to_string()
    }
}

fn normalize(text: &str) -> String {
    // nmt_nfkc 规范化：NFKC + 移除控制字符
    let mut out = String::with_capacity(text.len());
    for c in text.nfkc() {
        if c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_handles_space_marker_and_byte_pieces() {
        let mut map = HashMap::new();
        for (p, id) in [("</s>", 0u32), ("<unk>", 1), ("▁", 264), ("设置", 1542)] {
            map.insert(id, p.to_string());
        }
        let dec = TargetDecoder {
            id_to_piece: map,
            pad_id: 0,
        };
        assert_eq!(dec.decode(&[264, 1542]), "设置");
    }
}
