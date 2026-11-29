use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 2;
pub const DEFAULT_ACCENT: u8 = 10;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Item {
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    pub done: bool,
}

impl Item {
    pub fn set_line(&mut self, line: &str) {
        let (text, comment) = line.split_once("//").unwrap_or((line, ""));
        self.text = text.trim().to_owned();
        self.comment = comment.trim().to_owned();
    }

    pub fn line(&self) -> String {
        if self.comment.is_empty() {
            self.text.clone()
        } else {
            format!("{} // {}", self.text, self.comment)
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Task {
    #[serde(default)]
    pub id: u64,
    #[serde(flatten)]
    pub item: Item,
    #[serde(default)]
    pub children: Vec<Item>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Row {
    pub task: usize,
    pub child: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub schema_version: u32,
    #[serde(default)]
    pub always_on_top: bool,
    #[serde(default)]
    pub language: Language,
    #[serde(default = "enabled")]
    pub global_shortcut: bool,
    #[serde(default = "default_accent")]
    pub accent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_size: Option<WindowSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_position: Option<WindowPosition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_page: Option<u64>,
    #[serde(default)]
    pub shortcut_key: ShortcutKey,
    #[serde(default)]
    pub(crate) next_id: u64,
    pub pages: Vec<Page>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WindowSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WindowPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ShortcutKey {
    #[default]
    Grave,
    F10,
    F11,
    F12,
}

impl ShortcutKey {
    pub const OPTIONS: [Self; 4] = [Self::Grave, Self::F10, Self::F11, Self::F12];

    pub fn label(self, language: Language) -> &'static str {
        match self {
            Self::Grave => language.text("Ё", "`"),
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
        }
    }

    pub fn scan_code(self) -> u32 {
        match self {
            Self::Grave => 0x29,
            Self::F10 => 0x44,
            Self::F11 => 0x57,
            Self::F12 => 0x58,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Ru,
    En,
}

impl Language {
    pub fn text<'a>(self, russian: &'a str, english: &'a str) -> &'a str {
        match self {
            Self::Ru => russian,
            Self::En => english,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Page {
    #[serde(default)]
    pub id: u64,
    pub title: String,
    pub tasks: Vec<Task>,
}

fn enabled() -> bool {
    true
}

fn default_accent() -> u8 {
    DEFAULT_ACCENT
}

impl Default for Document {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            always_on_top: false,
            language: Language::Ru,
            global_shortcut: true,
            accent: DEFAULT_ACCENT,
            window_size: None,
            window_position: None,
            last_page: None,
            shortcut_key: ShortcutKey::Grave,
            next_id: 1,
            pages: Vec::new(),
        }
    }
}

impl Document {
    pub fn page_index(&self, id: u64) -> Option<usize> {
        self.pages.iter().position(|page| page.id == id)
    }

    pub fn assign_ids(&mut self) {
        use std::collections::HashSet;
        let mut used = HashSet::new();
        let largest = self
            .pages
            .iter()
            .flat_map(|page| std::iter::once(page.id).chain(page.tasks.iter().map(|task| task.id)))
            .max()
            .unwrap_or(0);
        let mut next = self.next_id.max(largest.wrapping_add(1)).max(1);
        for id in self.pages.iter_mut().flat_map(|page| {
            std::iter::once(&mut page.id).chain(page.tasks.iter_mut().map(|task| &mut task.id))
        }) {
            if *id == 0 || !used.insert(*id) {
                while !used.insert(next) {
                    next = next.wrapping_add(1).max(1);
                }
                *id = next;
            }
            next = next.max(id.wrapping_add(1)).max(1);
        }
        self.next_id = next;
    }
}

#[derive(Clone)]
pub enum Deletion {
    Page {
        index: usize,
        page: Page,
    },
    Task {
        page_id: u64,
        index: usize,
        task: Task,
    },
    Child {
        page_id: u64,
        task_id: u64,
        index: usize,
        item: Item,
    },
}

impl Deletion {
    pub fn remove_page(document: &mut Document, index: usize) -> Option<Self> {
        (index < document.pages.len()).then(|| Self::Page {
            index,
            page: document.pages.remove(index),
        })
    }

    pub fn remove_item(page: &mut Page, row: Row) -> Option<Self> {
        let task = page.tasks.get_mut(row.task)?;
        match row.child {
            Some(index) if index < task.children.len() => Some(Self::Child {
                page_id: page.id,
                task_id: task.id,
                index,
                item: task.children.remove(index),
            }),
            None => Some(Self::Task {
                page_id: page.id,
                index: row.task,
                task: page.tasks.remove(row.task),
            }),
            _ => None,
        }
    }

    pub fn restore(self, document: &mut Document) -> Option<(usize, Option<Row>)> {
        match self {
            Self::Page { index, page } => {
                let index = index.min(document.pages.len());
                document.pages.insert(index, page);
                Some((index, None))
            }
            Self::Task {
                page_id,
                index,
                task,
            } => {
                let page = document.page_index(page_id)?;
                let tasks = &mut document.pages[page].tasks;
                let index = index.min(tasks.len());
                tasks.insert(index, task);
                Some((
                    page,
                    Some(Row {
                        task: index,
                        child: None,
                    }),
                ))
            }
            Self::Child {
                page_id,
                task_id,
                index,
                item,
            } => {
                let page = document.page_index(page_id)?;
                let tasks = &mut document.pages[page].tasks;
                let task = tasks.iter().position(|task| task.id == task_id)?;
                let children = &mut tasks[task].children;
                let index = index.min(children.len());
                children.insert(index, item);
                Some((
                    page,
                    Some(Row {
                        task,
                        child: Some(index),
                    }),
                ))
            }
        }
    }
}

impl Page {
    pub fn rows(&self) -> impl Iterator<Item = (Row, &Item)> {
        self.tasks.iter().enumerate().flat_map(|(index, task)| {
            let root = (
                Row {
                    task: index,
                    child: None,
                },
                &task.item,
            );
            std::iter::once(root).chain(task.children.iter().enumerate().map(
                move |(child, item)| {
                    (
                        Row {
                            task: index,
                            child: Some(child),
                        },
                        item,
                    )
                },
            ))
        })
    }

    pub fn row_count(&self) -> usize {
        self.tasks.iter().map(|task| 1 + task.children.len()).sum()
    }

    pub fn item_mut(&mut self, row: Row) -> &mut Item {
        let task = &mut self.tasks[row.task];
        match row.child {
            Some(index) => &mut task.children[index],
            None => &mut task.item,
        }
    }

    pub fn insert(&mut self, after: Option<Row>, root: bool) -> Row {
        if let Some(row) = after.filter(|_| !root) {
            let children = &mut self.tasks[row.task].children;
            let index = row.child.map_or(children.len(), |child| child + 1);
            children.insert(index, Item::default());
            Row {
                task: row.task,
                child: Some(index),
            }
        } else {
            let index = after.map_or(0, |row| row.task + 1);
            self.tasks.insert(index, Task::default());
            Row {
                task: index,
                child: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserting_from_a_subtask_adds_a_sibling_or_a_new_root() {
        let mut document = Page::default();
        let first = document.insert(None, false);
        let last = document.insert(Some(first), true);
        document.item_mut(last).text = "Последняя задача".into();

        let child = document.insert(Some(first), false);
        let sibling = document.insert(Some(child), false);
        let root = document.insert(Some(sibling), true);

        assert_eq!(
            sibling,
            Row {
                task: 0,
                child: Some(1)
            }
        );
        assert_eq!(
            root,
            Row {
                task: 1,
                child: None
            }
        );
        assert_eq!(document.tasks[0].children.len(), 2);
        assert!(document.tasks[1].children.is_empty());
        assert_eq!(document.tasks[2].item.text, "Последняя задача");
    }

    #[test]
    fn undo_finds_the_parent_after_the_list_changes() {
        let mut document = Document::default();
        let mut page = Page::default();
        let parent = page.insert(None, true);
        let child = page.insert(Some(parent), false);
        page.item_mut(child).text = "Подпункт".into();
        document.pages.push(page);
        document.assign_ids();
        let deletion = Deletion::remove_item(&mut document.pages[0], child).unwrap();

        document.pages.insert(0, Page::default());
        document.pages[1].insert(None, true);
        document.assign_ids();
        let (page, row) = deletion.restore(&mut document).unwrap();
        assert_eq!(page, 1);
        assert_eq!(row.unwrap().task, 1);
        assert_eq!(document.pages[1].tasks[1].children[0].text, "Подпункт");
    }
}
