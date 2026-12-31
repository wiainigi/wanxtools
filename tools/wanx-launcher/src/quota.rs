//! 文件索引的按搜索根目录公平配额收集器。
//!
//! 总条目上限按搜索根目录均分（余数按顺序补 1），每个根目录先收集自有配额；
//! 超出配额的文件进入有界溢出池。全部扫描结束后，若某些根目录文件不足、仍有剩余名额，
//! 再按根目录轮询从溢出池补齐：既避免靠前目录独占全部配额，也不浪费总容量。

use crate::cache::FileEntry;

pub(crate) struct RootQuotaCollector {
    quotas: Vec<usize>,
    counts: Vec<usize>,
    baseline: Vec<FileEntry>,
    overflow: Vec<Vec<FileEntry>>,
    overflow_total: usize,
    limit: usize,
}

impl RootQuotaCollector {
    /// 以 `limit` 为总条目上限，为 `roots` 个搜索根目录创建收集器。
    pub(crate) fn new(roots: usize, limit: usize) -> Self {
        let base = if roots == 0 { 0 } else { limit / roots };
        let rem = if roots == 0 { 0 } else { limit % roots };
        let quotas = (0..roots)
            .map(|i| base + usize::from(i < rem))
            .collect();
        Self {
            quotas,
            counts: vec![0; roots],
            baseline: Vec::new(),
            overflow: (0..roots).map(|_| Vec::new()).collect(),
            overflow_total: 0,
            limit,
        }
    }

    /// 是否仍愿意接收该根目录的条目（配额未满，或溢出池仍有空间）。
    pub(crate) fn wants(&self, root: usize) -> bool {
        match self.quotas.get(root) {
            None => false,
            Some(&quota) => self.counts[root] < quota || self.overflow_total < self.limit,
        }
    }

    /// 该根目录是否已无法再贡献条目（配额已满且溢出池已满），用于提前剪枝。
    pub(crate) fn root_saturated(&self, root: usize) -> bool {
        match self.quotas.get(root) {
            None => true,
            Some(&quota) => {
                self.all_quotas_met()
                    || (self.counts[root] >= quota && self.overflow_total >= self.limit)
            }
        }
    }

    /// 所有根目录均已达配额（基线收集已满），无需继续扫描。
    pub(crate) fn all_quotas_met(&self) -> bool {
        self.limit > 0 && self.baseline.len() >= self.limit
    }

    /// 收录一条命中文件：先占本根目录配额，超出后进入溢出池（总容量 `limit`）。
    pub(crate) fn push(&mut self, root: usize, entry: FileEntry) {
        if root >= self.quotas.len() {
            return;
        }
        if self.counts[root] < self.quotas[root] {
            self.counts[root] += 1;
            self.baseline.push(entry);
        } else if self.overflow_total < self.limit {
            self.overflow[root].push(entry);
            self.overflow_total += 1;
        }
    }

    /// 结束收集：返回配额内的基线条目，并用溢出池按根目录轮询补齐剩余名额。
    pub(crate) fn finish(mut self) -> Vec<FileEntry> {
        let mut entries = std::mem::take(&mut self.baseline);
        if entries.len() >= self.limit {
            entries.truncate(self.limit);
            return entries;
        }
        let mut lists: Vec<std::vec::IntoIter<FileEntry>> = std::mem::take(&mut self.overflow)
            .into_iter()
            .map(Vec::into_iter)
            .collect();
        'outer: loop {
            let mut progressed = false;
            for it in lists.iter_mut() {
                if entries.len() >= self.limit {
                    break 'outer;
                }
                if let Some(entry) = it.next() {
                    entries.push(entry);
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> FileEntry {
        FileEntry {
            path: format!(r"C:\root\{name}"),
            name: name.to_string(),
            size: 1,
            is_text: false,
            initials: String::new(),
            full_pinyin: Vec::new(),
        }
    }

    #[test]
    fn quotas_split_limit_evenly_with_remainder() {
        let mut c = RootQuotaCollector::new(3, 10);
        let mut pushed = 0usize;
        for i in 0..4 {
            pushed += 1;
            c.push(0, entry(&format!("a{i}")));
        }
        for i in 0..3 {
            pushed += 1;
            c.push(1, entry(&format!("b{i}")));
        }
        for i in 0..3 {
            pushed += 1;
            c.push(2, entry(&format!("c{i}")));
        }
        assert_eq!(pushed, 10);
        // 基线恰好填满总上限（4 + 3 + 3）。
        assert!(c.all_quotas_met());
        let out = c.finish();
        assert_eq!(out.len(), 10);
        assert!(out.iter().any(|e| e.name == "a3"));
        assert!(out.iter().any(|e| e.name == "c2"));
    }

    #[test]
    fn unused_quota_is_refilled_from_overflow_round_robin() {
        // root0 文件远超配额、root1 仅 2 个：root1 不足的名额应从 root0 溢出池补齐。
        let mut c = RootQuotaCollector::new(2, 10);
        for i in 0..100 {
            c.push(0, entry(&format!("a{i:03}")));
        }
        c.push(1, entry("b0"));
        c.push(1, entry("b1"));
        let out = c.finish();
        assert_eq!(out.len(), 10);
        assert_eq!(out.iter().filter(|e| e.name.starts_with('b')).count(), 2);
        assert_eq!(out.iter().filter(|e| e.name.starts_with('a')).count(), 8);
        // 补入的是溢出池按顺序的前几条（a005、a006、a007）。
        for name in ["b0", "b1", "a005", "a006", "a007"] {
            assert!(out.iter().any(|e| e.name == name), "缺少 {name}");
        }
    }

    #[test]
    fn single_root_behaves_like_global_cap() {
        let mut c = RootQuotaCollector::new(1, 3);
        for i in 0..5 {
            c.push(0, entry(&format!("f{i}")));
        }
        assert!(c.all_quotas_met());
        assert!(c.root_saturated(0));
        let out = c.finish();
        let names: Vec<&str> = out.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["f0", "f1", "f2"]);
    }

    #[test]
    fn zero_roots_or_limit_are_safe() {
        let mut c = RootQuotaCollector::new(0, 10);
        assert!(!c.wants(0));
        assert!(!c.all_quotas_met());
        c.push(0, entry("x"));
        assert!(c.finish().is_empty());

        let mut z = RootQuotaCollector::new(2, 0);
        assert!(!z.wants(0));
        z.push(0, entry("x"));
        assert!(z.finish().is_empty());
    }
}
