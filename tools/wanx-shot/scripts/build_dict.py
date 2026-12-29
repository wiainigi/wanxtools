#!/usr/bin/env python3
"""生成内置极轻汉英双向词典 assets/dict.bin。

输入（不入库，仅生成阶段读取）：
  - zh_en_cedict.sqlite：CC-CEDICT（Hydrolinx 打包，MIT/CC BY-SA 4.0）
  - en_lexicon.txt：英文 IPA 词表（THU-SPMI/Chinese-English-dictionary-resources，Apache-2.0）

输出格式（对应 src/dict.rs）：
  未压缩头: b"WXDT1" + u32 n + u32 raw_len
  deflate(raw): lines[n*8] + u32 text_len + text + zh_sorted[n*4] + en_sorted[n*4]
  text 每行: zh\ten\tipa\n
"""

import os
import re
import sqlite3
import struct
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TMP = Path(os.environ.get("TEMP", "/tmp"))
SQLITE = TMP / "zh_en_cedict.sqlite"
LEXICON = TMP / "en_lexicon.txt"
OUT = Path(__file__).resolve().parents[1] / "assets" / "dict.bin"

MAX_ROWS = 18000
CJK = re.compile(r"^[\u3400-\u9fff\uF900-\uFAFF]+$")
GLOSS_NOISE = re.compile(r"\([^)]*\)|\[[^\]]*\]|<[^>]*>")


def load_ipa():
    out = {}
    if not LEXICON.is_file():
        return out
    with LEXICON.open("r", encoding="utf-8", errors="ignore") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) >= 2 and parts[0] and parts[1].strip():
                out.setdefault(parts[0].strip().lower(), parts[1].strip().split()[0])
    return out


def clean_gloss(g: str) -> str:
    g = GLOSS_NOISE.sub(" ", g)
    g = re.sub(r"\s+", " ", g).strip(" ,;.")
    # 取首个义项，避免长句占用体积
    for sep in ("; ", "；", " / "):
        if sep in g:
            g = g.split(sep)[0].strip()
    if len(g) > 54:
        g = g[:54].rsplit(" ", 1)[0]
    return g.strip(" ,;.")


def main():
    if not SQLITE.is_file():
        print(f"缺少 {SQLITE}", file=sys.stderr)
        return 1
    ipa_map = load_ipa()
    print(f"已加载 IPA 词表: {len(ipa_map)} 条")

    con = sqlite3.connect(str(SQLITE))
    rows = con.execute("select headword, gloss from entries").fetchall()
    con.close()

    # 收集候选：纯汉字词条，词长 1-4，英文释义简洁且有效。
    cand = []
    for zh, gloss in rows:
        zh = (zh or "").strip()
        if not zh or len(zh) > 4 or not CJK.match(zh):
            continue
        en = clean_gloss(gloss or "")
        if not en or not any("a" <= c.lower() <= "z" for c in en):
            continue
        # 优先常用词：2 字 > 1/3 字 > 4 字，释义越短越常见
        score = (0 if len(zh) == 2 else 1 if len(zh) in (1, 3) else 2) * 100 + len(en) // 8
        cand.append((score, zh, en))
    cand.sort(key=lambda x: (x[0], x[1]))
    cand = cand[:MAX_ROWS]
    print(f"候选词条: {len(cand)}")

    # 去重同中文词，保留最短释义（最常见）
    seen = {}
    for _, zh, en in cand:
        if zh not in seen or len(en) < len(seen[zh]):
            seen[zh] = en
    entries = sorted(seen.items(), key=lambda kv: kv[0])
    n = len(entries)

    def ipa_for(en: str) -> str:
        for w in re.findall(r"[a-z][a-z'\- ]*", en.lower()):
            w = w.strip()
            if w in ipa_map:
                return ipa_map[w]
        return ""

    lines = []
    off = 0
    for zh, en in entries:
        line = f"{zh}\t{en}\t{ipa_for(en)}\n"
        lines.append((off, len(line.encode("utf-8")), line))
        off += len(line.encode("utf-8"))
    text = "".join(x[2] for x in lines).encode("utf-8")

    zh_sorted = sorted(range(n), key=lambda i: entries[i][0])
    en_sorted = sorted(range(n), key=lambda i: entries[i][1].lower())

    raw = bytearray()
    for o, l, _ in lines:
        raw += struct.pack("<II", o, l)
    raw += struct.pack("<I", len(text))
    raw += text
    for i in zh_sorted:
        raw += struct.pack("<I", i)
    for i in en_sorted:
        raw += struct.pack("<I", i)

    compressed = zlib.compress(bytes(raw), level=9, wbits=-15)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(b"WXDT1" + struct.pack("<II", n, len(raw)) + compressed)
    with_ipa = sum(1 for _, _, l in lines if "\t\t" not in l)
    print(
        f"写入 {OUT}: {n} 词条, 有 IPA {with_ipa}, "
        f"原始 {len(raw)/1024:.1f} KiB, 压缩 {len(compressed)/1024:.1f} KiB"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
