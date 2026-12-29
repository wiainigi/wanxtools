#!/usr/bin/env python3
"""生成内置汉英双向词典 assets/dict.bin。

输入（不入库，仅生成阶段读取）：
  - zh_en_cedict.sqlite：CC-CEDICT（MDBG，CC BY-SA 4.0）
  - en_lexicon.txt：英文 IPA 词表（THU-SPMI/Chinese-English-dictionary-resources，Apache-2.0）

输出格式（对应 src/dict.rs）：
  未压缩头: b"WXDT3" + u32 n + u32 raw_len
  deflate(raw):
    lines[n*8] + u32 text_len + text + zh_sorted[n*4] + en_sorted[n*4]
    + u32 ipa_n + ipa_lines[ipa_n*8] + u32 ipa_text_len + ipa_text
    + u32 rev_n + rev_lines[rev_n*8] + u32 rev_text_len + rev_text
  text 每行: zh\ten\tipa\n
  ipa_text 每行: word\tipa\n（按 word 升序，供逐词查询完整音标）
  rev_text 每行: en_key\tzh1,zh2,...\n（按 en_key 升序，英→中反向索引）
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

# 完整收录 CC-CEDICT 中纯汉字、长度不超过 8 的词条（约 12 万条，压缩后约 2.7 MB）。
MAX_ROWS = 130000
MAX_ZH_LEN = 8
CJK = re.compile(r"^[\u3400-\u9fff\uF900-\uFAFF]+$")
GLOSS_NOISE = re.compile(r"\([^)]*\)|\[[^\]]*\]|<[^>]*>")
# 英文释义中混入的中文（CC-CEDICT 的 variant / used in / 地名注释等）。
CJK_CH = "\u3400-\u9fff\uf900-\ufaff"
CJK_CHAR = re.compile(f"[{CJK_CH}]")
CJK_CLAUSE = re.compile(rf"[{CJK_CH}]+(?:\|[{CJK_CH}]+)*")
# 英文释义以“引用另一个中文词”开头：variant of X / erhua form of X / see X / used in X ...
REF_PREFIX = re.compile(
    r"^(?:(?:old |erhua )?(?:variant|form) of\b|see(?: also)?\b|used in\b|"
    r"abbr\.? for\b|surname\b|also (?:written|known as|called)\b)",
    re.I,
)
# 含中文释义清理后以这些残片开头的段（如 “also …” / “CL: 个” / “abbr. for …”）整段丢弃。
SEGMENT_DROP = re.compile(
    r"^(?:(?:old |erhua )?(?:variant|form) of(?=\s|,|;|$)|used in(?=\s|,|;|$)|"
    r"see(?: also)?(?=\s|,|;|$)|also(?=\s|,|;|$)|abbr\.?(?: for)?(?=\s|,|;|$)|"
    r"surname(?=\s|,|;|$)|aka(?=\s|,|;|$)|lit\.?(?=\s|,|;|$)|CL:?)",
    re.I,
)
# 中文被删除后语法残缺的异体字引用附注（如 “less common variant of …”）整段丢弃。
SEGMENT_VARIANT = re.compile(r"\b(?:variant|form) of\b", re.I)
# 删除中文后末尾残留的孤立连词 / 引用词 / 量词残片。
TAIL_RESIDUE = re.compile(
    r"(?:[\s,;/]+(?:(?:old |erhua )?(?:variant|form) of(?=\s|$)|used in(?=\s|$)|"
    r"see(?: also)?(?=\s|$)|abbr\.?(?: for)?(?=\s|$)|surname(?=\s|$)|"
    r"also(?:\s+(?:written|known as|called))?(?=\s|$)|aka(?=\s|$)|"
    r"lit\.?(?=\s|$)|CL:?|and|or|of|the|a|an|in|to|with|for|at))+$",
    re.I,
)


def load_ipa():
    """读取英文 IPA 词表：源文件音素以空格分隔，需拼接为完整音标（不能只取第一个音素）。"""
    out = {}
    if not LEXICON.is_file():
        return out
    with LEXICON.open("r", encoding="utf-8", errors="ignore") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) >= 2 and parts[0] and parts[1].strip():
                ipa = "".join(parts[1].split())
                if ipa:
                    out.setdefault(parts[0].strip().lower(), ipa)
    return out


def clean_gloss(g: str) -> str:
    """去掉读音括注并取首个义项（此处不截断，先保留完整文本供中文清理与引用解析）。"""
    g = GLOSS_NOISE.sub(" ", g)
    g = re.sub(r"\s+", " ", g).strip(" ,;.")
    # 取首个义项，避免长句占用体积
    for sep in ("; ", "；", " / "):
        if sep in g:
            g = g.split(sep)[0].strip()
    return g.strip(" ,;.")


def clip_gloss(g: str) -> str:
    """把释义限制在约 54 字符内；优先按 '/' 义项边界截断，避免把词条砍成 'to' 之类虚词残片。"""
    g = g.strip(" ,;:/")
    if len(g) <= 54:
        return g
    parts = [p.strip(" ,;:") for p in g.split("/")]
    out = ""
    for p in parts:
        if not p:
            continue
        cand = f"{out}/{p}" if out else p
        if len(cand) > 54:
            break
        out = cand
    if out:
        return out.strip(" ,;:/")
    # 单个义项本身就超过 54 字符：按空格在词边界截断，并去掉尾部孤立虚词。
    first = parts[0] if parts else g
    cut = first[:54].rsplit(" ", 1)[0].strip(" ,;:/")
    prev = None
    while prev != cut:
        prev = cut
        cut = TAIL_RESIDUE.sub("", cut).strip(" ,;:/")
    if not cut or len(cut) < 4:
        cut = first[:54].strip(" ,;:/")
    return cut


def strip_cjk_gloss(en: str) -> str:
    """删除英文释义中混入的中文词及随之残留的标点 / 残片，返回纯英文部分。"""
    s = CJK_CLAUSE.sub(" ", en)
    s = re.sub(r"\s+", " ", s)
    s = re.sub(r"\s+([,;:.])", r"\1", s)
    parts = []
    for part in s.split("/"):
        part = part.strip(" ,;:.")
        if not part or SEGMENT_DROP.match(part) or SEGMENT_VARIANT.search(part):
            continue
        parts.append(part)
    s = "/".join(parts)
    s = re.sub(r"([,;:])(?:\s*[,;:])+", r"\1", s)
    prev = None
    while prev != s:
        prev = s
        s = TAIL_RESIDUE.sub("", s).strip(" ,;:/")
    return s


def resolve_reference(en: str, raw: dict, cache: dict, depth: int) -> str:
    """释义引用了另一个中文词时，借用目标词条的英文释义（如 傢具 -> 家具 -> furniture）。"""
    if depth >= 4:
        return ""
    m = CJK_CLAUSE.search(en)
    if not m:
        return ""
    for alt in m.group(0).split("|"):
        target = raw.get(alt)
        if not target:
            continue
        out = normalize_english(alt, target, raw, cache, depth + 1)
        if out:
            return out
    return ""


def normalize_english(zh: str, en: str, raw: dict, cache: dict, depth: int = 0) -> str:
    """确保词条英文释义为纯英文：删除中文注释 / 量词 / 地名说明，引用型释义解析到目标词条。"""
    if not CJK_CHAR.search(en):
        return en
    if zh in cache:
        return cache[zh]
    cache[zh] = ""  # 防止互相引用导致递归
    out = ""
    if REF_PREFIX.match(en):
        out = resolve_reference(en, raw, cache, depth)
    else:
        cleaned = strip_cjk_gloss(en)
        if (
            cleaned
            and re.search(r"[A-Za-z]", cleaned)
            and not SEGMENT_DROP.match(cleaned)
            and not SEGMENT_VARIANT.search(cleaned)
        ):
            out = cleaned
        else:
            out = resolve_reference(en, raw, cache, depth)
    cache[zh] = out
    return out


# 反向索引用常用汉字表（GB2312 一级 3755 字），过滤 CC-CEDICT 中的生僻字 / 异体字。
def load_common_hanzi():
    out = set()
    for b1 in range(0xB0, 0xD8):
        for b2 in range(0xA1, 0xFF):
            try:
                out.add(bytes([b1, b2]).decode("gb2312"))
            except UnicodeDecodeError:
                pass
    return out


# 虚词 / 助动词 / 介词：只作语法功能词，不作为从 CC-CEDICT 释义反推中文释义的实词证据。
REV_STOP = set(
    "to of the a an in on at for with by from and or is are am was were be been being "
    "do does did have has had will would can could may might must shall should not no "
    "i you he she it we they me him her us them my your his its our their this that "
    "these those as if but so than then there here up down out off over under into "
    "onto about after before during through between among all some any more most much "
    "many very just only also too not yes".split()
)
REV_WORD = re.compile(r"[a-z][a-z'\-]*")

# 高频英文词校准：CC-CEDICT 是汉英词典，虚词与最高频词无法从释义共现可靠反推
# （例如 "to" 出现在数万条 "to die / to float" 释义中），此处仅对高频词做人工校准；
# 其余约 3 万条英文词全部由 CC-CEDICT 真实释义自动反向索引生成。
CURATED_EN_ZH = {
    "to": "到,向,往,给,去,对于",
    "of": "的,属于,由,关于",
    "the": "这,那,该,定冠词",
    "a": "一,一个,某个",
    "an": "一,一个",
    "and": "和,与,并且,而",
    "or": "或,或者,还是",
    "but": "但是,但,却,不过",
    "if": "如果,假如,是否",
    "because": "因为,由于",
    "in": "在,里,内,于",
    "on": "在,上,关于",
    "at": "在,于,向",
    "for": "为,为了,给,因为",
    "with": "和,与,用,带着",
    "by": "由,被,通过,靠",
    "from": "从,来自,离",
    "as": "作为,像,当,因为",
    "is": "是",
    "are": "是",
    "am": "是",
    "was": "是,曾是",
    "were": "是,曾是",
    "be": "是,成为,在",
    "been": "是,曾是",
    "being": "是,存在",
    "do": "做,干,助动词",
    "does": "做,助动词",
    "did": "做,助动词",
    "have": "有,已经,吃,进行",
    "has": "有,已经",
    "had": "有,已经",
    "will": "将,会,愿意",
    "would": "将,会,愿意",
    "can": "能,可以,会",
    "could": "能,可以,会",
    "may": "可以,可能,愿",
    "might": "可能,会",
    "must": "必须,一定",
    "should": "应该,应当",
    "shall": "将,应该",
    "not": "不,没,无",
    "no": "不,没有,无",
    "yes": "是,对,嗯",
    "i": "我",
    "you": "你,你们,您",
    "he": "他",
    "she": "她",
    "it": "它",
    "we": "我们",
    "they": "他们,她们,它们",
    "me": "我",
    "him": "他",
    "her": "她,她的",
    "us": "我们",
    "them": "他们,她们,它们",
    "my": "我的",
    "your": "你的,你们的",
    "his": "他的",
    "its": "它的",
    "our": "我们的",
    "their": "他们的,她们的,它们的",
    "this": "这,这个",
    "that": "那,那个,引导从句",
    "these": "这些",
    "those": "那些",
    "who": "谁",
    "what": "什么",
    "which": "哪个,哪",
    "when": "何时,当,什么时候",
    "where": "哪里,哪儿",
    "why": "为什么,为何",
    "how": "怎么,怎样,如何",
    "all": "全部,都,所有",
    "some": "一些,某些,有点",
    "any": "任何,一些",
    "many": "许多,很多,多",
    "much": "许多,大量,很",
    "more": "更多,更",
    "most": "最,大多数,大部分",
    "very": "很,非常,极",
    "too": "也,太,过于",
    "so": "所以,如此,很",
    "than": "比,比起",
    "then": "然后,那时,那么",
    "there": "那里,那儿",
    "here": "这里,这儿",
    "about": "关于,大约,到处",
    "after": "之后,以后,后面",
    "before": "之前,以前,前面",
    "under": "在下面,下面,低于",
    "over": "在上方,超过,结束",
    "out": "出去,外面,离开",
    "up": "向上,起来,上升",
    "down": "向下,下来,下降",
    "off": "离开,关掉,脱落",
    "into": "进入,到里面",
    "through": "通过,穿过,凭借",
    "between": "在之间,两者之间",
    "during": "在期间,期间",
    "against": "反对,靠着,对抗",
    "without": "没有,不带",
    "only": "只,仅仅,唯一",
    "just": "刚刚,只,正好",
    "also": "也,还,而且",
    "still": "仍然,还,静止",
    "already": "已经",
    "never": "从不,从未",
    "always": "总是,一直",
    "often": "经常,常常",
    "sometimes": "有时,有时候",
    "again": "再,又,再次",
    "now": "现在,如今",
    "today": "今天,今日",
    "tomorrow": "明天",
    "yesterday": "昨天",
    "hello": "你好,喂,哈喽",
    "hi": "你好,嗨",
    "thank": "谢谢,感谢",
    "thanks": "谢谢,多谢",
    "sorry": "对不起,抱歉",
    "please": "请,拜托",
    "ok": "好,可以,没问题",
    "good": "好,良好,益处",
    "bad": "坏,糟糕,不好",
    "great": "好,很棒,伟大",
    "nice": "好,美好,友善",
    "happy": "快乐,高兴,幸福",
    "sad": "悲伤,难过",
    "big": "大,大的",
    "small": "小,小的",
    "large": "大,大的,大量",
    "little": "小,一点,少量",
    "new": "新,新的",
    "old": "旧,老,老的",
    "long": "长,长的,长久",
    "short": "短,短的,矮",
    "high": "高,高的",
    "low": "低,低的",
    "hot": "热,热的,辣",
    "cold": "冷,冷的,感冒",
    "warm": "暖,温暖的",
    "cool": "凉,凉爽,酷",
    "beautiful": "美丽,漂亮,美好",
    "pretty": "漂亮,相当,可爱",
    "fast": "快,快的",
    "slow": "慢,慢的",
    "easy": "容易,简单",
    "hard": "难,困难,努力,硬",
    "right": "对,正确,右边,权利",
    "wrong": "错,错误,不对",
    "true": "真,真的,正确",
    "false": "假,假的,错误",
    "free": "自由,免费,空闲",
    "busy": "忙,忙碌",
    "important": "重要,要紧",
    "difficult": "困难,难",
    "different": "不同,不一样",
    "same": "相同,一样,同样",
    "real": "真,真实,真正",
    "simple": "简单,简易",
    "special": "特别,特殊",
    "famous": "著名,有名",
    "young": "年轻,年轻的",
    "strong": "强,强壮,强烈",
    "weak": "弱,虚弱,薄弱",
    "rich": "富,富有,丰富",
    "poor": "穷,贫穷,差",
    "clean": "干净,清洁,打扫",
    "dirty": "脏,肮脏",
    "full": "满,充满,饱",
    "empty": "空,空的,清空",
    "open": "开,打开,开放",
    "close": "关,关闭,靠近",
    "people": "人,人们,人民",
    "person": "人,个人",
    "man": "男人,人",
    "woman": "女人,妇女",
    "child": "孩子,小孩,儿童",
    "boy": "男孩,男生",
    "girl": "女孩,女生",
    "friend": "朋友,友人",
    "family": "家庭,家人",
    "home": "家,回家,家乡",
    "house": "房子,房屋,住宅",
    "room": "房间,屋子,空间",
    "water": "水,浇水,饮水",
    "food": "食物,食品,吃食",
    "eat": "吃,进食",
    "drink": "喝,饮料,饮酒",
    "coffee": "咖啡",
    "tea": "茶,茶叶",
    "rice": "米饭,大米,稻",
    "bread": "面包",
    "meat": "肉,肉类",
    "fruit": "水果,果实",
    "apple": "苹果",
    "book": "书,书本,书籍",
    "tool": "工具,器具,器械,刀具",
    "dog": "狗,犬,小狗,狗子",
    "cat": "猫,猫咪,小猫,猫只",
    "sun": "太阳,阳光,日",
    "furniture": "家具,家什",
    "pen": "笔,钢笔",
    "paper": "纸,纸张,论文",
    "computer": "电脑,计算机",
    "phone": "电话,手机",
    "car": "汽车,车,小汽车",
    "bus": "公共汽车,公交车",
    "train": "火车,列车,训练",
    "plane": "飞机",
    "bike": "自行车,单车",
    "money": "钱,金钱,货币",
    "price": "价格,价钱",
    "time": "时间,时候,次",
    "year": "年,年份,岁",
    "month": "月,月份",
    "day": "天,日,白天",
    "night": "夜,夜晚,晚上",
    "morning": "早上,上午,早晨",
    "afternoon": "下午",
    "evening": "傍晚,晚上",
    "week": "周,星期,礼拜",
    "hour": "小时,钟头",
    "minute": "分钟,一会儿",
    "work": "工作,干活,作品",
    "job": "工作,职业,职位",
    "school": "学校,上学,校",
    "student": "学生,学员",
    "teacher": "老师,教师",
    "learn": "学习,学会",
    "study": "学习,研究,书房",
    "read": "读,阅读,朗读",
    "write": "写,写作,书写",
    "speak": "说,讲,说话",
    "talk": "谈话,交谈,说话",
    "say": "说,讲",
    "tell": "告诉,讲述,分辨",
    "ask": "问,请求,询问",
    "answer": "回答,答案,答复",
    "know": "知道,认识,了解",
    "think": "想,认为,思考",
    "want": "要,想要,希望",
    "need": "需要,必须,必要",
    "like": "喜欢,像,如同",
    "love": "爱,喜爱,恋爱",
    "hate": "恨,讨厌,憎恶",
    "help": "帮助,帮忙,助手",
    "make": "做,制作,使,制造",
    "go": "去,走,前往",
    "come": "来,来到,过来",
    "get": "得到,获得,取得,到达",
    "give": "给,给予,赠送",
    "take": "拿,取,带,花费",
    "put": "放,放置,安放",
    "see": "看见,看到,会见",
    "look": "看,瞧,看起来",
    "watch": "看,观看,手表",
    "hear": "听见,听到",
    "listen": "听,倾听",
    "feel": "感觉,觉得,摸",
    "find": "找到,发现,觉得",
    "buy": "买,购买",
    "sell": "卖,出售,销售",
    "pay": "付,支付,付款",
    "use": "使用,用,利用",
    "run": "跑,运行,经营,流淌",
    "walk": "走,步行,散步",
    "sit": "坐,坐下",
    "stand": "站,站立,忍受",
    "sleep": "睡觉,睡眠,睡",
    "wake": "醒,醒来,唤醒",
    "start": "开始,启动,出发",
    "stop": "停止,停下,车站",
    "wait": "等待,等,等候",
    "leave": "离开,留下,出发",
    "stay": "停留,待,留下",
    "live": "住,生活,活着",
    "die": "死,死亡,去世",
    "play": "玩,播放,演奏,比赛",
    "draw": "画,绘制,拉",
    "show": "显示,展示,给看",
    "bring": "带来,拿来,引起",
    "send": "发送,寄,派人",
    "build": "建造,建立,建设",
    "break": "打破,弄坏,休息",
    "cut": "切,剪,割,削减",
    "hold": "拿,握住,举行",
    "keep": "保持,保留,保存",
    "let": "让,允许,使",
    "set": "设置,放置,确立",
    "turn": "转,转动,变成,轮流",
    "move": "移动,搬动,感动",
    "try": "尝试,试,努力",
    "check": "检查,核对",
    "call": "叫,打电话,称呼",
    "China": "中国,中华",
    "Chinese": "中文,中国,中国人",
    "English": "英语,英文,英国人",
    "world": "世界,天下,环球",
    "life": "生活,生命,人生",
    "country": "国家,乡下,国土",
    "city": "城市,都市",
    "street": "街道,街,马路",
    "road": "路,道路,公路",
    "shop": "商店,店铺,购物",
    "store": "商店,储存,店铺",
    "office": "办公室,事务所,办公",
    "hospital": "医院",
    "restaurant": "餐厅,饭馆,餐馆",
    "hotel": "酒店,旅馆,宾馆",
    "airport": "机场",
    "station": "车站,站,局",
    "market": "市场,集市,行情",
    "bank": "银行,河岸,堤",
    "question": "问题,疑问,询问",
    "problem": "问题,难题,毛病",
    "idea": "主意,想法,念头",
    "reason": "原因,理由,道理",
    "result": "结果,成果",
    "way": "方法,方式,道路",
    "thing": "东西,事物,事情",
    "something": "某物,某事,一些东西",
    "anything": "任何东西,任何事",
    "nothing": "没有东西,没什么,无",
    "everything": "一切,所有东西",
    "somebody": "某人,有人",
    "anybody": "任何人,谁",
    "nobody": "没有人,无人",
    "everybody": "每个人,大家",
    "word": "词,单词,话语",
    "language": "语言,言语",
    "sentence": "句子",
    "meaning": "意思,含义,意义",
    "name": "名字,名称,姓名",
    "number": "数字,号码,数量",
    "color": "颜色,色彩",
    "colour": "颜色,色彩",
    "red": "红,红色",
    "blue": "蓝,蓝色",
    "green": "绿,绿色",
    "yellow": "黄,黄色",
    "black": "黑,黑色",
    "white": "白,白色",
    "one": "一,一个",
    "two": "二,两,两个",
    "three": "三,三个",
    "four": "四,四个",
    "five": "五,五个",
    "six": "六,六个",
    "seven": "七,七个",
    "eight": "八,八个",
    "nine": "九,九个",
    "ten": "十,十个",
    "first": "第一,首先,最初",
    "last": "最后,上一个,持续",
    "next": "下一个,接下来,下次",
    "thank you": "谢谢,多谢,感谢",
    "good morning": "早上好,早安",
    "good night": "晚安",
    "how are you": "你好吗,你怎么样",
    "excuse me": "打扰一下,请问,借过",
    "goodbye": "再见,拜拜",
    "bye": "再见,拜拜",
    "welcome": "欢迎,不客气",
    "no problem": "没问题,不客气",
    "of course": "当然",
    "a little": "一点,一点儿",
    "a lot": "很多,许多,大量",
    "because of": "因为,由于",
    "such as": "例如,比如",
    "for example": "例如,比如",
}


def build_reverse_index(rows):
    """从 CC-CEDICT 汉英释义建立英文词 -> 常用中文释义的反向索引，再叠加高频词校准。"""
    common = load_common_hanzi()
    best = {}
    for zh, gloss in rows:
        zh = (zh or "").strip()
        if not zh or len(zh) > 4 or not all(c in common for c in zh):
            continue
        g = GLOSS_NOISE.sub(" ", (gloss or "").replace("|", "/"))
        senses = [s.strip(" ,;.") for s in g.split("/") if s.strip(" ,;.")]
        for pos, s in enumerate(senses[:8]):
            words = REV_WORD.findall(s.lower())
            if not words:
                continue
            content = [w for w in words if w not in REV_STOP]
            exact = len(words) == 1
            base = (
                100
                - pos * 4
                - (0 if exact else 15)
                - (0 if len(zh) == 2 else 5 if len(zh) == 1 else 12)
                - (len(s.split()) - 1) * 3
            )
            for w in set(words):
                weight = max(1, base + (30 if w in content else 0))
                prev = best.get(w, {}).get(zh, 0)
                if weight > prev:
                    best.setdefault(w, {})[zh] = weight
    rev = {}
    for w, scores in best.items():
        ranked = sorted(scores.items(), key=lambda kv: (-kv[1], len(kv[0]), kv[0]))
        rev[w] = ",".join(zh for zh, _ in ranked[:6])
    for k, v in CURATED_EN_ZH.items():
        rev[k.lower()] = v
    return sorted(rev.items())


def main():
    if not SQLITE.is_file():
        print(f"缺少 {SQLITE}", file=sys.stderr)
        return 1
    ipa_map = load_ipa()
    print(f"已加载 IPA 词表: {len(ipa_map)} 条")

    con = sqlite3.connect(str(SQLITE))
    rows = con.execute("select headword, gloss from entries").fetchall()
    con.close()

    # 收集候选：纯汉字词条，词长 1-8，英文释义简洁且有效。
    cand = []
    for zh, gloss in rows:
        zh = (zh or "").strip()
        if not zh or len(zh) > MAX_ZH_LEN or not CJK.match(zh):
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
    raw = dict(seen)
    cache = {}
    resolved = {}
    dropped = 0
    for zh, en in raw.items():
        out = normalize_english(zh, en, raw, cache)
        out = clip_gloss(out) if out else ""
        if out:
            resolved[zh] = out
        else:
            dropped += 1
    print(f"纯英文释义规范化：丢弃 {dropped} 条无法转换的引用词条")
    entries = sorted(resolved.items(), key=lambda kv: kv[0])
    n = len(entries)

    def ipa_for(en: str) -> str:
        for w in re.findall(r"[a-z][a-z'\-]*", en.lower()):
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

    # 逐词音标表：收录词典英文释义中出现的所有英文单词，供界面按每个译文词查询完整音标。
    ipa_words = set()
    for _, en in entries:
        ipa_words.update(re.findall(r"[a-z][a-z'\-]*", en.lower()))
    ipa_rows = sorted((w, ipa_map[w]) for w in ipa_words if w in ipa_map)

    raw += struct.pack("<I", len(ipa_rows))
    ipa_text_parts = []
    ipa_off = 0
    for word, ipa in ipa_rows:
        line = f"{word}\t{ipa}\n"
        b = line.encode("utf-8")
        raw += struct.pack("<II", ipa_off, len(b))
        ipa_text_parts.append(line)
        ipa_off += len(b)
    ipa_text = "".join(ipa_text_parts).encode("utf-8")
    raw += struct.pack("<I", len(ipa_text))
    raw += ipa_text

    # 英→中反向索引表：由 CC-CEDICT 英文释义反推 + 高频词校准，供常见英文词直接出中文。
    rev_entries = build_reverse_index(rows)
    raw += struct.pack("<I", len(rev_entries))
    rev_text_parts = []
    rev_off = 0
    for word, zh_list in rev_entries:
        line = f"{word}\t{zh_list}\n"
        b = line.encode("utf-8")
        raw += struct.pack("<II", rev_off, len(b))
        rev_text_parts.append(line)
        rev_off += len(b)
    rev_text = "".join(rev_text_parts).encode("utf-8")
    raw += struct.pack("<I", len(rev_text))
    raw += rev_text

    compressed = zlib.compress(bytes(raw), level=9, wbits=-15)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(b"WXDT3" + struct.pack("<II", n, len(raw)) + compressed)
    with_ipa = sum(1 for _, _, l in lines if "\t\t" not in l)
    print(
        f"写入 {OUT}: {n} 词条, 有 IPA {with_ipa}, 逐词音标 {len(ipa_rows)}, "
        f"反向索引 {len(rev_entries)}, 原始 {len(raw)/1024:.1f} KiB, 压缩 {len(compressed)/1024:.1f} KiB"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
