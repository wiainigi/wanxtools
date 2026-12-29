//! 待办记事数据存储：`<运行目录>/data/todo/state.json`。
//!
//! 每个待办 / 记事都是一个独立完整对象：
//! - 待办对象包含一个待办列表（`entries`）；
//! - 记事对象包含一份多行文本（`content`）；
//! 两者都具备标题与是否在贴边胶囊中显示（`visible`）。
//! 每次修改后以临时文件 + 重命名原子写盘。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::FEATURE_DIR;

/// 对象类型：待办（列表） / 记事（文件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TodoKind {
    #[default]
    Todo,
    Note,
}

/// 待办列表中的单个条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TodoEntry {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

/// 单个待办 / 记事对象。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: u64,
    #[serde(default)]
    pub kind: TodoKind,
    #[serde(default)]
    pub title: String,
    /// 记事对象的正文；待办对象不使用该字段（保留用于旧数据迁移与兼容）。
    #[serde(default)]
    pub content: String,
    /// 待办对象的条目列表。
    #[serde(default)]
    pub entries: Vec<TodoEntry>,
    /// 是否显示在展开的贴边胶囊列表中（右键菜单列表项前的选框）。
    #[serde(default = "default_visible")]
    pub visible: bool,
    /// 对象编辑窗口（子胶囊界面）记住的位置与大小：逻辑像素 `[x, y, w, h]`。
    #[serde(default)]
    pub editor_rect: Option<[i32; 4]>,
}

fn default_visible() -> bool {
    true
}

/// 待办记事完整数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TodoData {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub next_id: u64,
    #[serde(default)]
    pub next_entry_id: u64,
    /// 贴边主胶囊最近一次被上下拖动后的顶部 y（主显示器逻辑像素；None 表示默认居中）。
    #[serde(default)]
    pub main_y: Option<i32>,
    /// 右键管理菜单被拖动后记住的位置：逻辑像素 `[x, y]`（None 表示默认贴靠胶囊）。
    #[serde(default)]
    pub menu_pos: Option<[i32; 2]>,
    #[serde(default)]
    pub items: Vec<TodoItem>,
}

/// 程序数据根目录：`<运行目录>/data/todo`。
pub fn data_root() -> PathBuf {
    wanx_core::Config::runtime_dir()
        .join("data")
        .join(FEATURE_DIR)
}

pub fn state_file(root: &Path) -> PathBuf {
    root.join("state.json")
}

/// 解析旧版待办文本行：支持 `- [x] `、`[ ] `、`- ` 等前缀。
fn parse_todo_line(line: &str) -> (bool, &str) {
    let l = line.trim();
    for (pref, done) in [
        ("- [x] ", true),
        ("- [X] ", true),
        ("- [ ] ", false),
        ("[x] ", true),
        ("[X] ", true),
        ("[ ] ", false),
    ] {
        if let Some(rest) = l.strip_prefix(pref) {
            return (done, rest);
        }
    }
    if let Some(rest) = l.strip_prefix("- ") {
        return (false, rest);
    }
    (false, l)
}

impl TodoData {
    /// 规整编号与非法数据，兼容手工编辑或旧版本文件。
    pub fn normalize(&mut self) {
        let max_id = self.items.iter().map(|t| t.id).max().unwrap_or(0);
        self.next_id = self.next_id.max(max_id.saturating_add(1)).max(1);

        // 旧版本中待办对象的正文为多行文本：迁移为待办条目列表。
        let mut max_entry_id = 0u64;
        for item in &mut self.items {
            for e in &item.entries {
                max_entry_id = max_entry_id.max(e.id);
            }
            if item.kind == TodoKind::Todo
                && item.entries.is_empty()
                && !item.content.trim().is_empty()
            {
                for line in item.content.lines() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let (done, text) = parse_todo_line(line);
                    item.entries.push(TodoEntry {
                        id: 0,
                        text: text.to_string(),
                        done,
                    });
                }
                item.content.clear();
            }
        }
        let mut next_entry = self
            .next_entry_id
            .max(max_entry_id.saturating_add(1))
            .max(1);
        for item in &mut self.items {
            for e in &mut item.entries {
                if e.id == 0 {
                    e.id = next_entry;
                    next_entry = next_entry.saturating_add(1);
                }
            }
        }
        self.next_entry_id = next_entry;
    }

    pub fn load_from(root: &Path) -> Self {
        let path = state_file(root);
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<TodoData>(&text) {
                Ok(mut data) => {
                    data.normalize();
                    data
                }
                Err(_) => Self::default(),
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save_to(&self, root: &Path) -> Result<(), String> {
        std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let path = state_file(root);
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load() -> Self {
        let mut data = Self::load_from(&data_root());
        data.normalize();
        data
    }

    pub fn save(&self) {
        if let Err(e) = self.save_to(&data_root()) {
            eprintln!("[WanxTools] 待办记事保存失败：{e}");
        }
    }

    /// 新建一个待办（列表）或记事（文件）对象（默认显示），返回新增项副本。
    pub fn add(&mut self, kind: TodoKind) -> TodoItem {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        let title = match kind {
            TodoKind::Todo => "新待办",
            TodoKind::Note => "新记事",
        };
        let item = TodoItem {
            id,
            kind,
            title: title.to_string(),
            content: String::new(),
            entries: Vec::new(),
            visible: true,
            editor_rect: None,
        };
        self.items.push(item.clone());
        item
    }

    pub fn item(&self, id: u64) -> Option<&TodoItem> {
        self.items.iter().find(|t| t.id == id)
    }

    pub fn item_mut(&mut self, id: u64) -> Option<&mut TodoItem> {
        self.items.iter_mut().find(|t| t.id == id)
    }

    pub fn remove_item(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|t| t.id != id);
        self.items.len() != before
    }

    pub fn toggle_visible(&mut self, id: u64) -> bool {
        if let Some(item) = self.item_mut(id) {
            item.visible = !item.visible;
            true
        } else {
            false
        }
    }

    /// 为指定待办对象追加一个空条目。
    pub fn add_entry(&mut self, item_id: u64) -> Option<TodoEntry> {
        self.add_entry_after(item_id, None)
    }

    /// 在指定条目之后插入一个空条目；`after` 为 None 时追加到末尾。
    pub fn add_entry_after(&mut self, item_id: u64, after: Option<u64>) -> Option<TodoEntry> {
        let exists = self
            .items
            .iter()
            .any(|t| t.id == item_id && t.kind == TodoKind::Todo);
        if !exists {
            return None;
        }
        let id = self.next_entry_id.max(1);
        self.next_entry_id = id.saturating_add(1);
        let entry = TodoEntry {
            id,
            text: String::new(),
            done: false,
        };
        let item = self.item_mut(item_id)?;
        let pos = after
            .and_then(|aid| item.entries.iter().position(|e| e.id == aid))
            .map(|i| i + 1)
            .unwrap_or(item.entries.len());
        item.entries.insert(pos, entry.clone());
        Some(entry)
    }

    /// 将条目 `entry_id` 移动到 `target_id` 所在位置（拖动排序）。
    pub fn reorder_entry(&mut self, item_id: u64, entry_id: u64, target_id: u64) -> bool {
        if entry_id == target_id {
            return false;
        }
        let Some(item) = self.item_mut(item_id) else {
            return false;
        };
        let Some(from) = item.entries.iter().position(|e| e.id == entry_id) else {
            return false;
        };
        let Some(target_orig) = item.entries.iter().position(|e| e.id == target_id) else {
            return false;
        };
        let moved = item.entries.remove(from);
        let target_now = item
            .entries
            .iter()
            .position(|e| e.id == target_id)
            .unwrap_or(0);
        // 向下拖动时插到目标之后，向上拖动时插到目标之前：被拖条目占据目标原位置。
        let insert_at = if from < target_orig {
            target_now + 1
        } else {
            target_now
        };
        item.entries
            .insert(insert_at.min(item.entries.len()), moved);
        true
    }

    pub fn entry_mut(&mut self, item_id: u64, entry_id: u64) -> Option<&mut TodoEntry> {
        self.item_mut(item_id)?
            .entries
            .iter_mut()
            .find(|e| e.id == entry_id)
    }

    pub fn remove_entry(&mut self, item_id: u64, entry_id: u64) -> bool {
        let Some(item) = self.item_mut(item_id) else {
            return false;
        };
        let before = item.entries.len();
        item.entries.retain(|e| e.id != entry_id);
        item.entries.len() != before
    }

    pub fn visible_items(&self) -> impl Iterator<Item = &TodoItem> {
        self.items.iter().filter(|t| t.visible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_toggle_and_persistence() {
        let root = std::env::temp_dir().join(format!(
            "wanx-todo-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let mut data = TodoData::default();
        let t = data.add(TodoKind::Todo);
        let n = data.add(TodoKind::Note);
        assert_eq!(data.items.len(), 2);
        assert!(t.visible && n.visible);
        assert!(data.toggle_visible(t.id));
        assert_eq!(data.visible_items().count(), 1);
        let e = data.add_entry(t.id).unwrap();
        data.entry_mut(t.id, e.id).unwrap().text = "条目".into();
        data.item_mut(t.id).unwrap().title = "改标题".into();
        data.item_mut(n.id).unwrap().content = "内容".into();
        data.save_to(&root).unwrap();

        let mut loaded = TodoData::load_from(&root);
        loaded.normalize();
        assert_eq!(loaded.items.len(), 2);
        assert_eq!(loaded.item_mut(t.id).unwrap().title, "改标题");
        assert_eq!(loaded.item_mut(t.id).unwrap().entries.len(), 1);
        assert_eq!(loaded.item_mut(t.id).unwrap().entries[0].text, "条目");
        assert_eq!(loaded.item_mut(n.id).unwrap().content, "内容");
        assert_eq!(loaded.items[0].kind, TodoKind::Todo);
        assert_eq!(loaded.items[1].kind, TodoKind::Note);
        assert!(!loaded.items[0].visible);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn entries_insert_after_and_reorder() {
        let mut data = TodoData::default();
        let t = data.add(TodoKind::Todo);
        let a = data.add_entry(t.id).unwrap();
        let b = data.add_entry(t.id).unwrap();
        // 在 a 之后插入 c：顺序 a, c, b。
        let c = data.add_entry_after(t.id, Some(a.id)).unwrap();
        let ids = |d: &TodoData| {
            d.item(t.id)
                .unwrap()
                .entries
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&data), vec![a.id, c.id, b.id]);
        // 拖动排序：把 b 拖到 a 位置 → b, a, c。
        assert!(data.reorder_entry(t.id, b.id, a.id));
        assert_eq!(ids(&data), vec![b.id, a.id, c.id]);
        // 把 b 拖到 c 位置 → a, c, b。
        assert!(data.reorder_entry(t.id, b.id, c.id));
        assert_eq!(ids(&data), vec![a.id, c.id, b.id]);
        assert!(!data.reorder_entry(t.id, a.id, a.id));
    }

    #[test]
    fn migrates_legacy_todo_content() {
        let mut item = TodoItem {
            id: 1,
            kind: TodoKind::Todo,
            title: "旧待办".into(),
            content: "- [x] 已完成\n- 未完成".into(),
            entries: Vec::new(),
            visible: true,
            editor_rect: None,
        };
        let mut data = TodoData {
            version: 1,
            next_id: 2,
            next_entry_id: 0,
            main_y: None,
            menu_pos: None,
            items: Vec::new(),
        };
        data.items.push(item.clone());
        data.normalize();
        item = data.items[0].clone();
        assert_eq!(item.entries.len(), 2);
        assert!(item.entries[0].done);
        assert_eq!(item.entries[0].text, "已完成");
        assert_eq!(item.entries[1].text, "未完成");
        assert!(item.content.is_empty());
        assert!(item.entries[0].id != 0 && item.entries[1].id != 0);
    }
}
