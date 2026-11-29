mod editor;
mod hotkey;
mod render;

use std::cell::RefCell;
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use todo::model::{
    DEFAULT_ACCENT, Deletion, Document, Item, Language, Page, Row, ShortcutKey, WindowPosition,
    WindowSize,
};
use todo::storage::{Loaded, Storage};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::System::Threading::AttachThreadInput;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const BACKGROUND: COLORREF = 0x161413;
const SELECTED: COLORREF = 0x2b2721;
const TEXT: COLORREF = 0xe7ebe9;
const MUTED: COLORREF = 0xa9a7a2;
const PALETTE: [u32; 16] = [
    0x101010, 0xA52936, 0x38834C, 0xA47727, 0x3256A8, 0x8F468E, 0x30828A, 0xBBBBBB, 0x737373,
    0xFF6874, 0xB5DDB0, 0xF8D87A, 0x84A8FF, 0xE29AE3, 0x8BE1E4, 0xF7F7F7,
];
const WM_HIGHLIGHT: u32 = WM_APP + 1;
const WM_SUMMON: u32 = WM_APP + 2;
const APP_ICON: u16 = 1;
const MIN_WIDTH: i32 = 255;
const MIN_HEIGHT: i32 = 126;
const DEFAULT_WINDOW_SIZE: WindowSize = WindowSize {
    width: 630,
    height: 460,
};

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Screen {
    Overview,
    Page(usize),
    Settings,
    Shortcut,
}

enum Draft {
    Title { index: usize, new: bool },
    Item { page: Page, row: Row },
}

struct App {
    window: HWND,
    edit: HWND,
    icon: HICON,
    font: HFONT,
    small: HFONT,
    dpi: i32,
    document: Document,
    storage: Storage,
    draft: Option<Draft>,
    screen: Screen,
    before_settings: Screen,
    settings_selection: (usize, usize),
    overview_selected: usize,
    selected: usize,
    scroll: usize,
    wheel: i32,
    shortcut: Option<hotkey::Hook>,
    last_window_bounds: RECT,
    deletions: Vec<Deletion>,
}

impl App {
    fn px(&self, value: i32) -> i32 {
        (value * self.dpi + 48) / 96
    }

    fn label<'a>(&self, ru: &'a str, en: &'a str) -> &'a str {
        self.document.language.text(ru, en)
    }

    fn accent_index(&self) -> usize {
        let index = self.document.accent as usize;
        if index < PALETTE.len() {
            index
        } else {
            DEFAULT_ACCENT as usize
        }
    }

    fn accent(&self) -> COLORREF {
        let color = PALETTE[self.accent_index()];
        let (r, g, b) = ((color >> 16) & 255, (color >> 8) & 255, color & 255);
        // Lift dark accents against the dark window while keeping their swatches exact.
        let brightness = (3 * r + 6 * g + b) / 10;
        if brightness < 130 {
            let lift = |value| value + (255 - value) * (130 - brightness) / (255 - brightness);
            lift(r) | lift(g) << 8 | lift(b) << 16
        } else {
            colorref(color)
        }
    }

    fn swatch(&self, index: usize) -> RECT {
        let x = 65 + index as i32 * 11;
        rect(self.px(x), self.px(106), self.px(x + 9), self.px(9))
    }

    fn page(&self) -> Option<&Page> {
        match self.screen {
            Screen::Page(index) => self.document.pages.get(index),
            _ => None,
        }
    }

    fn view_page(&self) -> Option<&Page> {
        match &self.draft {
            Some(Draft::Item { page, .. }) => Some(page),
            _ => self.page(),
        }
    }

    fn client(&self) -> RECT {
        let mut bounds = rect(0, 0, 0, 0);
        unsafe { GetClientRect(self.window, &mut bounds) };
        bounds
    }

    fn count(&self) -> usize {
        match self.screen {
            Screen::Overview => {
                self.document.pages.len()
                    + usize::from(matches!(self.draft, Some(Draft::Title { new: true, .. })))
            }
            Screen::Page(_) => self.view_page().map_or(0, Page::row_count),
            Screen::Settings | Screen::Shortcut => 0,
        }
    }

    fn row_height(&self) -> i32 {
        self.px(if self.screen == Screen::Overview {
            34
        } else {
            27
        })
    }

    fn row_top(&self) -> i32 {
        self.px(65)
    }

    fn visible(&self) -> usize {
        ((self.client().bottom - self.row_top() - self.px(6)) / self.row_height()).max(1) as usize
    }

    fn row_y(&self, index: usize) -> i32 {
        self.row_top() + (index - self.scroll) as i32 * self.row_height()
    }

    fn check_x(&self, row: Row) -> i32 {
        self.px(if row.child.is_some() { 58 } else { 29 })
    }

    fn content_x(&self, row: Row) -> i32 {
        self.check_x(row) + self.px(40)
    }

    fn caption_start(&self) -> i32 {
        self.client().right - self.px(126)
    }

    fn caption_button(&self, index: i32) -> RECT {
        let x = self.caption_start() + self.px(30 * index);
        rect(x, self.px(5), x + self.px(30), self.px(23))
    }

    fn selected_row(&self) -> Option<Row> {
        self.page()?.rows().nth(self.selected).map(|(row, _)| row)
    }

    fn redraw(&self) {
        unsafe { InvalidateRect(self.window, null(), 0) };
    }

    fn reveal(&mut self, index: usize) {
        self.scroll = self
            .scroll
            .min(index)
            .max((index + 1).saturating_sub(self.visible()));
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.min(self.count().saturating_sub(self.visible()));
    }

    fn draft_row(&self) -> Option<usize> {
        match (&self.draft, self.screen) {
            (Some(Draft::Title { index, .. }), Screen::Overview) => Some(*index),
            (Some(Draft::Item { page, row }), Screen::Page(_)) => {
                page.rows().position(|(candidate, _)| *row == candidate)
            }
            _ => None,
        }
    }

    fn layout(&mut self) {
        if let Some(index) = self.draft_row() {
            self.reveal(index);
        } else {
            self.clamp_scroll();
        }
        self.place_editor();
        self.redraw();
    }

    fn place_editor(&self) {
        let (x, y) = match (&self.draft, self.screen) {
            (Some(Draft::Title { .. }), Screen::Page(_)) => (self.px(49), self.px(33)),
            (Some(Draft::Title { .. }), Screen::Overview) => (
                self.px(29),
                self.row_y(self.draft_row().unwrap()) + self.px(3),
            ),
            (Some(Draft::Item { row, .. }), Screen::Page(_)) => (
                self.content_x(*row),
                self.row_y(self.draft_row().unwrap()) + self.px(3),
            ),
            _ => return,
        };
        let width = (self.client().right - self.px(12) - x).max(1);
        unsafe { MoveWindow(self.edit, x, y, width, self.px(22), 1) };
    }

    fn begin(&mut self, draft: Draft, text: &str) {
        let comment = matches!(draft, Draft::Item { .. });
        self.draft = Some(draft);
        self.layout();
        editor::begin(self.edit, text, comment);
        unsafe { SetFocus(self.edit) };
    }

    fn insert(&mut self, root: bool) {
        let Some(mut page) = self.page().cloned() else {
            return;
        };
        let row = page.insert(self.selected_row(), root);
        self.begin(Draft::Item { page, row }, "");
    }

    fn new_page(&mut self) {
        self.begin(
            Draft::Title {
                index: self.document.pages.len(),
                new: true,
            },
            "",
        );
    }

    fn edit_title(&mut self) {
        let index = match self.screen {
            Screen::Page(index) => index,
            Screen::Overview => self.selected,
            Screen::Settings | Screen::Shortcut => return,
        };
        if let Some(page) = self.document.pages.get(index) {
            let title = page.title.clone();
            self.begin(Draft::Title { index, new: false }, &title);
        }
    }

    fn edit_item(&mut self) -> bool {
        let item = self.page().and_then(|page| {
            page.rows()
                .nth(self.selected)
                .map(|(row, item)| (row, item.line(), page.clone()))
        });
        if let Some((row, text, page)) = item {
            self.begin(Draft::Item { page, row }, &text);
            true
        } else {
            false
        }
    }

    fn type_in_item(&mut self, message: &MSG) -> bool {
        if self.draft.is_none() {
            let character = message.wParam as u16;
            if character < 0x20 || character == 0x7f || !self.edit_item() {
                return false;
            }
            editor::end(self.edit);
        }
        if !editor::pair(self.edit, message.wParam as u16) {
            unsafe { SendMessageW(self.edit, WM_CHAR, message.wParam, message.lParam) };
        }
        true
    }

    fn hide_editor(&mut self) {
        self.draft = None;
        unsafe {
            ShowWindow(self.edit, SW_HIDE);
            SetFocus(self.window);
        }
        self.reveal(self.selected);
        self.redraw();
    }

    fn finish(&mut self) -> bool {
        let Some(draft) = &self.draft else {
            return true;
        };
        let text = editor::text(self.edit);
        let mut document = self.document.clone();
        let mut selection = self.selected;
        let mut open_new = None;
        match draft {
            Draft::Title { .. } if text.trim().is_empty() => {
                self.hide_editor();
                return false;
            }
            Draft::Title { index, new } => {
                let title = text.trim().to_owned();
                if *new {
                    document.pages.push(Page {
                        title,
                        ..Page::default()
                    });
                    open_new = Some(*index);
                } else if document.pages[*index].title == title {
                    self.hide_editor();
                    return true;
                } else {
                    document.pages[*index].title = title;
                }
            }
            Draft::Item { page, row } => {
                let Screen::Page(index) = self.screen else {
                    return false;
                };
                let mut page = page.clone();
                let item = page.item_mut(*row);
                let mut updated = Item {
                    done: item.done,
                    ..Item::default()
                };
                updated.set_line(&text);
                if updated.text.is_empty() {
                    self.hide_editor();
                    return false;
                }
                if *item == updated {
                    self.hide_editor();
                    return true;
                }
                *item = updated;
                selection = page
                    .rows()
                    .position(|(candidate, _)| *row == candidate)
                    .unwrap_or(self.selected);
                document.pages[index] = page;
            }
        }
        if !self.persist(document) {
            return false;
        }
        self.selected = selection;
        self.hide_editor();
        if let Some(index) = open_new {
            self.open_page(index);
        }
        true
    }

    fn persist(&mut self, mut document: Document) -> bool {
        document.assign_ids();
        document.last_page = self.workspace_page();
        match self.storage.save(&document) {
            Ok(()) => {
                self.document = document;
                self.redraw();
                true
            }
            Err(error) => {
                self.error(
                    "Не удалось сохранить изменения.",
                    "Could not save changes.",
                    &error,
                );
                false
            }
        }
    }

    fn workspace_page(&self) -> Option<u64> {
        let screen = match self.screen {
            Screen::Settings | Screen::Shortcut => self.before_settings,
            screen => screen,
        };
        match screen {
            Screen::Page(index) => self.document.pages.get(index).map(|page| page.id),
            _ => None,
        }
    }

    fn error(&self, ru: &str, en: &str, error: &io::Error) {
        alert(self.window, &format!("{}\n\n{error}", self.label(ru, en)));
    }

    fn open_page(&mut self, index: usize) {
        if index < self.document.pages.len() {
            self.overview_selected = index;
            self.screen = Screen::Page(index);
            self.selected = 0;
            self.scroll = 0;
            self.redraw();
        }
    }

    fn back(&mut self) {
        match self.screen {
            Screen::Page(_) => {
                self.screen = Screen::Overview;
                self.selected = self.overview_selected;
                self.reveal(self.selected);
            }
            Screen::Settings => {
                self.screen = self.before_settings;
                (self.selected, self.scroll) = self.settings_selection;
                self.clamp_scroll();
            }
            Screen::Shortcut => {
                self.screen = Screen::Settings;
                self.selected = 1;
            }
            Screen::Overview => (),
        }
        self.redraw();
    }

    fn settings(&mut self) {
        if matches!(self.screen, Screen::Settings | Screen::Shortcut) {
            self.back();
        } else {
            self.before_settings = self.screen;
            self.settings_selection = (self.selected, self.scroll);
            self.screen = Screen::Settings;
            self.selected = 0;
            self.scroll = 0;
            self.redraw();
        }
    }

    fn shortcut_settings(&mut self) {
        self.screen = Screen::Shortcut;
        self.selected = ShortcutKey::OPTIONS
            .iter()
            .position(|&key| key == self.document.shortcut_key)
            .unwrap_or(0);
        self.redraw();
    }

    fn change_shortcut(&mut self, index: usize) {
        let Some(&key) = ShortcutKey::OPTIONS.get(index) else {
            return;
        };
        self.selected = index;
        if key != self.document.shortcut_key {
            let mut document = self.document.clone();
            document.shortcut_key = key;
            if self.persist(document) {
                if let Some(hook) = &self.shortcut {
                    hook.configure(key);
                }
            }
        }
        self.redraw();
    }

    fn shortcut_option(&self, index: usize) -> RECT {
        let x = 14 + 54 * index as i32;
        rect(self.px(x), self.px(90), self.px(x + 48), self.px(24))
    }

    fn language(&mut self, language: Language) {
        if language != self.document.language {
            let mut document = self.document.clone();
            document.language = language;
            self.persist(document);
        }
    }

    fn change_accent(&mut self, index: usize) {
        if index < PALETTE.len() && index != self.accent_index() {
            let mut document = self.document.clone();
            document.accent = index as u8;
            self.persist(document);
        }
    }

    fn toggle_shortcut(&mut self) {
        let mut document = self.document.clone();
        document.global_shortcut = self.shortcut.is_none();
        if document.global_shortcut {
            match hotkey::Hook::install(self.window, document.shortcut_key) {
                Ok(hook) => {
                    if self.persist(document) {
                        self.shortcut = Some(hook);
                    }
                }
                Err(error) => self.error(
                    "Не удалось включить глобальную клавишу.",
                    "Could not enable the global shortcut.",
                    &error,
                ),
            }
        } else if self.persist(document) {
            self.shortcut = None;
        }
        self.redraw();
    }

    fn capture_bounds(&mut self) {
        let mut bounds = self.last_window_bounds;
        unsafe {
            if IsIconic(self.window) == 0
                && IsZoomed(self.window) == 0
                && GetWindowRect(self.window, &mut bounds) != 0
                && logical_size(bounds, self.dpi).is_some()
            {
                self.last_window_bounds = bounds;
            }
        }
    }

    fn remember_workspace(&mut self) {
        self.capture_bounds();
        let bounds = self.last_window_bounds;
        let size = logical_size(bounds, self.dpi);
        let position = Some(WindowPosition {
            x: bounds.left,
            y: bounds.top,
        });
        if size != self.document.window_size
            || position != self.document.window_position
            || self.workspace_page() != self.document.last_page
        {
            let mut document = self.document.clone();
            document.window_size = size;
            document.window_position = position;
            self.persist(document);
        }
    }

    fn delete_selection(&mut self) {
        let mut document = self.document.clone();
        let deletion = match self.screen {
            Screen::Overview => Deletion::remove_page(&mut document, self.selected),
            Screen::Page(index) => self
                .selected_row()
                .and_then(|row| Deletion::remove_item(&mut document.pages[index], row)),
            _ => None,
        };
        if let Some(deletion) = deletion {
            if self.persist(document) {
                if self.deletions.len() == 20 {
                    self.deletions.remove(0);
                }
                self.deletions.push(deletion);
                self.navigate(0);
            }
        }
    }

    fn undo_deletion(&mut self) {
        let Some(deletion) = self.deletions.last().cloned() else {
            return;
        };
        let mut document = self.document.clone();
        if let Some((page, row)) = deletion.restore(&mut document) {
            if self.persist(document) {
                self.deletions.pop();
                if let Some(row) = row {
                    self.open_page(page);
                    let index = self.document.pages[page]
                        .rows()
                        .position(|(candidate, _)| candidate == row)
                        .unwrap_or(0);
                    self.selected = index;
                } else {
                    self.screen = Screen::Overview;
                    self.selected = page;
                    self.overview_selected = page;
                }
                self.reveal(self.selected);
                self.redraw();
            }
        }
    }

    fn toggle_item(&mut self) {
        if let (Screen::Page(index), Some(row)) = (self.screen, self.selected_row()) {
            let mut document = self.document.clone();
            let item = document.pages[index].item_mut(row);
            item.done = !item.done;
            self.persist(document);
        }
    }

    fn toggle_pin(&mut self) {
        let mut document = self.document.clone();
        document.always_on_top = !document.always_on_top;
        if let Err(error) = set_topmost(self.window, document.always_on_top) {
            self.error(
                "Не удалось изменить закрепление окна.",
                "Could not change always-on-top.",
                &error,
            );
        } else if !self.persist(document) {
            let _ = set_topmost(self.window, self.document.always_on_top);
        }
    }

    fn navigate(&mut self, offset: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(offset)
            .min(self.count().saturating_sub(1));
        self.reveal(self.selected);
        self.redraw();
    }

    fn help(&self) {
        let message = self.label(
            "Общий список\nEnter — открыть страницу. Shift+Enter — создать. F2 — переименовать. Delete — удалить.\n\nСтраница\n↑/↓ — выбор. Пробел — галка. Щелчок по тексту или набор — правка. F3 — заголовок.\nEnter — подпункт. Shift+Enter — задача. Esc — назад. Delete — удалить. Ctrl+Z — вернуть удалённое.\n\nРедактор\nCtrl+Enter или щелчок вне поля — сохранить. Esc — отменить. // — комментарий.\nДвойная кавычка вставляется парой. Выделение можно обернуть в (), [] или {}.\n\nОкно\nF4 — поверх окон. F6 — настройки. Ctrl+Shift+{shortcut} — вызвать или свернуть ToDo.\nВ настройках ↑/↓ выбирают строку, ←/→ меняют язык или цвет. Enter на строке вызова открывает выбор клавиши.",
            "Overview\nEnter — open a page. Shift+Enter — create one. F2 — rename. Delete — remove.\n\nPage\n↑/↓ — select. Space — check. Click text or start typing to edit. F3 — rename.\nEnter — subtask. Shift+Enter — task. Esc — back. Delete — remove. Ctrl+Z — undo deletion.\n\nEditor\nCtrl+Enter or click outside the field to save. Esc — cancel. // — comment.\nDouble quotes are paired. Wrap a selection in (), [] or {}.\n\nWindow\nF4 — always on top. F6 — settings. Ctrl+Shift+{shortcut} shows or minimizes ToDo.\nIn settings, ↑/↓ select a row, and ←/→ change the language or color. Enter on the shortcut row opens the key picker.",
        );
        let message = message.replace(
            "{shortcut}",
            self.document.shortcut_key.label(self.document.language),
        );
        unsafe {
            MessageBoxW(
                self.window,
                wide(&message).as_ptr(),
                wide(self.label("Справка ToDo", "ToDo Help")).as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
            if self.draft.is_some() {
                SetFocus(self.edit);
            }
        }
    }

    fn key(&mut self, message: &MSG) -> bool {
        let key = message.wParam as u16;
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
        let repeat = (message.lParam & (1 << 30)) != 0;
        match key {
            VK_F1 => {
                if !repeat {
                    self.help();
                }
                return true;
            }
            VK_F4 => {
                if !repeat {
                    self.toggle_pin();
                }
                return true;
            }
            VK_F6 => {
                if !repeat && (self.finish() || self.draft.is_none()) {
                    self.settings();
                }
                return true;
            }
            _ => (),
        }
        if self.draft.is_some() {
            match key {
                VK_ESCAPE => self.hide_editor(),
                VK_RETURN if !repeat => {
                    let item = matches!(self.draft, Some(Draft::Item { .. }));
                    if self.finish() && item && (!ctrl || shift) {
                        self.insert(shift);
                    }
                }
                VK_RETURN => (),
                0x56 if ctrl => editor::paste(self.edit),
                _ => return false,
            }
            return true;
        }
        if self.screen == Screen::Shortcut {
            match key {
                VK_ESCAPE => self.back(),
                VK_LEFT | VK_RIGHT if !repeat => {
                    let step = if key == VK_LEFT {
                        ShortcutKey::OPTIONS.len() - 1
                    } else {
                        1
                    };
                    self.change_shortcut((self.selected + step) % ShortcutKey::OPTIONS.len());
                }
                VK_RETURN => self.back(),
                _ => return false,
            }
            return true;
        }
        if self.screen == Screen::Settings {
            match key {
                VK_ESCAPE => self.back(),
                VK_UP | VK_DOWN | VK_TAB if !repeat => {
                    let backwards = key == VK_UP || (key == VK_TAB && shift);
                    self.selected = (self.selected + if backwards { 2 } else { 1 }) % 3;
                    self.redraw();
                }
                VK_LEFT | VK_RIGHT if !repeat && self.selected == 2 => {
                    let step = if key == VK_LEFT { PALETTE.len() - 1 } else { 1 };
                    self.change_accent((self.accent_index() + step) % PALETTE.len());
                }
                VK_LEFT if self.selected == 0 => self.language(Language::Ru),
                VK_RIGHT if self.selected == 0 => self.language(Language::En),
                VK_SPACE if !repeat && self.selected != 2 => self.toggle_shortcut(),
                VK_RETURN if !repeat && self.selected == 1 => self.shortcut_settings(),
                _ => return false,
            }
            return true;
        }
        match key {
            VK_UP => self.navigate(-1),
            VK_DOWN => self.navigate(1),
            VK_PRIOR => self.navigate(-(self.visible() as isize)),
            VK_NEXT => self.navigate(self.visible() as isize),
            VK_HOME => self.navigate(isize::MIN),
            VK_END => self.navigate(isize::MAX),
            VK_ESCAPE => self.back(),
            VK_SPACE if !repeat => self.toggle_item(),
            VK_RETURN if !repeat && !ctrl => match self.screen {
                Screen::Page(_) => self.insert(shift),
                Screen::Overview if shift || self.document.pages.is_empty() => self.new_page(),
                Screen::Overview => self.open_page(self.selected),
                Screen::Settings | Screen::Shortcut => (),
            },
            VK_F2 if !repeat => match self.screen {
                Screen::Overview => self.edit_title(),
                _ => {
                    self.edit_item();
                }
            },
            VK_F3 if !repeat => self.edit_title(),
            VK_DELETE if !repeat => self.delete_selection(),
            0x5a if ctrl && !repeat => self.undo_deletion(),
            0x56 if ctrl && self.edit_item() => {
                editor::end(self.edit);
                editor::paste(self.edit);
            }
            _ => return false,
        }
        true
    }

    fn click(&mut self, x: i32, y: i32, double: bool) {
        let screen = self.screen;
        if !self.finish() && self.draft.is_some() {
            return;
        }
        unsafe { SetFocus(self.window) };
        let point = POINT { x, y };
        for index in 0..4 {
            if contains(self.caption_button(index), point) {
                if !double {
                    match index {
                        0 => self.toggle_pin(),
                        1 => self.settings(),
                        2 => {
                            unsafe { ShowWindow(self.window, SW_MINIMIZE) };
                        }
                        _ => {
                            unsafe { PostMessageW(self.window, WM_CLOSE, 0, 0) };
                        }
                    }
                }
                return;
            }
        }
        if screen != self.screen {
            return;
        }
        if y >= self.px(30) && y < self.px(57) {
            if self.screen == Screen::Overview {
                if !double
                    && x >= self.client().right - self.px(52)
                    && x < self.client().right - self.px(8)
                {
                    self.new_page();
                }
            } else if x >= self.px(10) && x < self.px(46) && !double {
                self.back();
            } else if double && self.page().is_some() && x >= self.px(49) {
                self.edit_title();
            }
            return;
        }
        if self.screen == Screen::Settings {
            if !double && y >= self.px(64) && y < self.px(82) {
                self.selected = 0;
                if x >= self.px(102) && x < self.px(142) {
                    self.language(Language::Ru);
                } else if x >= self.px(145) && x < self.px(185) {
                    self.language(Language::En);
                }
            } else if !double && y >= self.px(82) && y < self.px(101) && x >= self.px(26) {
                self.selected = 1;
                if x < self.px(55) {
                    self.toggle_shortcut();
                } else {
                    self.shortcut_settings();
                }
            } else if !double && y >= self.px(101) && y < self.px(123) {
                self.selected = 2;
                if let Some(index) =
                    (0..PALETTE.len()).find(|&index| contains(self.swatch(index), point))
                {
                    self.change_accent(index);
                }
            }
            self.redraw();
            return;
        }
        if self.screen == Screen::Shortcut {
            if !double {
                if let Some(index) = (0..ShortcutKey::OPTIONS.len())
                    .find(|&index| contains(self.shortcut_option(index), point))
                {
                    self.change_shortcut(index);
                }
            }
            return;
        }
        if y < self.row_top() || y >= self.row_top() + self.visible() as i32 * self.row_height() {
            return;
        }
        let index = self.scroll + ((y - self.row_top()) / self.row_height()) as usize;
        match self.screen {
            Screen::Overview if index < self.document.pages.len() => {
                self.selected = index;
                if double {
                    self.open_page(index);
                } else {
                    self.redraw();
                }
            }
            Screen::Page(_) => {
                let row = self
                    .page()
                    .and_then(|page| page.rows().nth(index).map(|(row, _)| row));
                if let Some(row) = row {
                    self.selected = index;
                    let checkbox = x >= self.check_x(row) && x < self.content_x(row);
                    if checkbox && !double {
                        self.toggle_item();
                    } else if x >= self.content_x(row)
                        && x < self.client().right - self.px(12)
                        && self.edit_item()
                    {
                        editor::place_caret(self.window, self.edit, point);
                    }
                    self.redraw();
                }
            }
            _ => (),
        }
    }

    fn wheel(&mut self, delta: i32) {
        if self.draft.is_some() {
            return;
        }
        self.wheel += delta;
        self.scroll = self
            .scroll
            .saturating_add_signed((-3 * (self.wheel / 120)) as isize);
        self.wheel %= 120;
        self.clamp_scroll();
        self.redraw();
    }

    fn hit_test(&self, mut p: POINT) -> LRESULT {
        unsafe { ScreenToClient(self.window, &mut p) };
        let bounds = self.client();
        let edge = self.px(5);
        let left = p.x < edge;
        let right = p.x >= bounds.right - edge;
        let result = match (left, right, p.y < edge, p.y >= bounds.bottom - edge) {
            (true, _, true, _) => HTTOPLEFT,
            (_, true, true, _) => HTTOPRIGHT,
            (true, _, _, true) => HTBOTTOMLEFT,
            (_, true, _, true) => HTBOTTOMRIGHT,
            (true, _, _, _) => HTLEFT,
            (_, true, _, _) => HTRIGHT,
            (_, _, true, _) => HTTOP,
            (_, _, _, true) => HTBOTTOM,
            _ if p.y < self.px(29) && p.x < self.caption_start() => HTCAPTION,
            _ => HTCLIENT,
        };
        result as LRESULT
    }

    fn summon(&self) {
        unsafe {
            let foreground = GetForegroundWindow();
            if foreground == self.window && IsIconic(self.window) == 0 {
                ShowWindow(self.window, SW_MINIMIZE);
                return;
            }
            if IsIconic(self.window) != 0 {
                ShowWindow(self.window, SW_RESTORE);
            }
            if SetForegroundWindow(self.window) == 0 {
                let source = GetWindowThreadProcessId(self.window, null_mut());
                let target = GetWindowThreadProcessId(foreground, null_mut());
                if target != 0 && target != source && AttachThreadInput(source, target, 1) != 0 {
                    SetForegroundWindow(self.window);
                    AttachThreadInput(source, target, 0);
                }
                BringWindowToTop(self.window);
            }
            SetFocus(if self.draft.is_some() {
                self.edit
            } else {
                self.window
            });
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.font);
            DeleteObject(self.small);
        }
    }
}

fn rect(x: i32, y: i32, right: i32, height: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right,
        bottom: y + height,
    }
}

fn contains(rect: RECT, p: POINT) -> bool {
    p.x >= rect.left && p.x < rect.right && p.y >= rect.top && p.y < rect.bottom
}

fn colorref(rgb: u32) -> COLORREF {
    rgb.swap_bytes() >> 8
}

fn point(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

fn logical_size(bounds: RECT, dpi: i32) -> Option<WindowSize> {
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    let logical = |value| ((i64::from(value) * 96 + i64::from(dpi / 2)) / i64::from(dpi)) as u32;
    Some(WindowSize {
        width: logical(width),
        height: logical(height),
    })
}

fn initial_bounds(size: WindowSize, position: Option<WindowPosition>, dpi: i32) -> RECT {
    let mut work = rect(0, 0, 0, 0);
    let mut restore_position = false;
    unsafe {
        if let Some(WindowPosition { x, y }) = position {
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL);
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if !monitor.is_null() && GetMonitorInfoW(monitor, &mut info) != 0 {
                restore_position = true;
                work = info.rcWork;
            }
        }
        if !restore_position
            && SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) == 0
        {
            work.right = GetSystemMetrics(SM_CXSCREEN);
            work.bottom = GetSystemMetrics(SM_CYSCREEN);
        }
    }
    let fit = |value: u32, min: i32, available: i32| {
        let limit = i64::from(available.max(1));
        let scale = |value| (i64::from(value) * i64::from(dpi) + 48) / 96;
        scale(value).clamp(scale(min as u32).min(limit), limit) as i32
    };
    let available_width = work.right - work.left;
    let available_height = work.bottom - work.top;
    let width = fit(size.width, MIN_WIDTH, available_width);
    let height = fit(size.height, MIN_HEIGHT, available_height);
    let (x, y) = match position.filter(|_| restore_position) {
        Some(position) => (
            position
                .x
                .clamp(work.left, (work.right - width).max(work.left)),
            position
                .y
                .clamp(work.top, (work.bottom - height).max(work.top)),
        ),
        None => (
            work.left + (available_width - width) / 2,
            work.top + (available_height - height) / 2,
        ),
    };
    rect(x, y, x + width, height)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_topmost(window: HWND, topmost: bool) -> io::Result<()> {
    let order = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    if unsafe {
        SetWindowPos(
            window,
            order,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn disable_system_frame(window: HWND) {
    unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_NCRENDERING_POLICY as u32,
            (&DWMNCRP_DISABLED as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            window,
            DWMWA_BORDER_COLOR as u32,
            (&DWMWA_COLOR_NONE as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }
}

fn alert(window: HWND, message: &str) {
    unsafe {
        MessageBoxW(
            window,
            wide(message).as_ptr(),
            wide("ToDo").as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_NCCALCSIZE | WM_NCPAINT => return 0,
        WM_NCACTIVATE => return unsafe { DefWindowProcW(window, msg, wp, -1) },
        WM_DWMCOMPOSITIONCHANGED => disable_system_frame(window),
        WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => {
            // Format after the native edit notification returns.
            unsafe { PostMessageW(window, WM_HIGHLIGHT, lp as WPARAM, 0) };
            return 0;
        }
        _ => (),
    }
    // Win32 can deliver nested messages during focus and layout changes.
    let result = APP.with(|state| {
        let mut state = state.try_borrow_mut().ok()?;
        let app = state.as_mut()?;
        match msg {
            WM_PAINT => app.paint(),
            WM_PRINTCLIENT => app.draw(wp as HDC, app.client()),
            WM_SIZE if wp != SIZE_MINIMIZED as usize => {
                app.capture_bounds();
                app.layout();
            }
            WM_MOVE => app.capture_bounds(),
            WM_EXITSIZEMOVE => app.remember_workspace(),
            WM_GETMINMAXINFO => unsafe {
                let limits = &mut *(lp as *mut MINMAXINFO);
                limits.ptMinTrackSize.x = app.px(MIN_WIDTH);
                limits.ptMinTrackSize.y = app.px(MIN_HEIGHT);
            },
            WM_NCHITTEST => return Some(app.hit_test(point(lp))),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let point = point(lp);
                app.click(point.x, point.y, msg == WM_LBUTTONDBLCLK);
            }
            WM_MOUSEWHEEL => app.wheel((wp >> 16) as i16 as i32),
            WM_HIGHLIGHT if wp as HWND == app.edit && app.draft.is_some() => {
                editor::highlight(app.edit, matches!(app.draft, Some(Draft::Item { .. })));
            }
            WM_HIGHLIGHT => (),
            WM_SUMMON => app.summon(),
            WM_CLOSE => {
                if app.finish() || app.draft.is_none() {
                    app.remember_workspace();
                    unsafe { DestroyWindow(window) };
                }
            }
            _ => return None,
        }
        Some(0)
    });
    result.unwrap_or_else(|| unsafe { DefWindowProcW(window, msg, wp, lp) })
}

pub fn run() {
    if let Err(error) = start() {
        alert(
            null_mut(),
            &format!("Не удалось открыть ToDo. / Could not open ToDo.\n\n{error}"),
        );
    }
}

fn start() -> io::Result<()> {
    let (storage, loaded) = Storage::open()?;
    let document = match loaded {
        Loaded::Current(document) => document,
        Loaded::Backup { document, reason } => {
            let language = document.language;
            let question = language.text(
                "Не удалось открыть tasks.json. Восстановить из резервной копии? Повреждённый файл будет сохранён отдельно.",
                "Could not open tasks.json. Restore the backup? The damaged file will be kept separately.",
            );
            let answer = unsafe {
                MessageBoxW(
                    null_mut(),
                    wide(&format!("{question}\n\n{reason}")).as_ptr(),
                    wide("ToDo").as_ptr(),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                )
            };
            if answer != IDYES {
                return Ok(());
            }
            storage.recover(&document)?;
            document
        }
    };
    unsafe {
        let status = OleInitialize(null());
        if status < 0 {
            return Err(io::Error::other(format!("OleInitialize: {status:#x}")));
        }
        let _ole = OleGuard;
        SetProcessDPIAware();
        let dpi = GetDpiForSystem().max(96) as i32;
        let bounds = initial_bounds(
            document.window_size.unwrap_or(DEFAULT_WINDOW_SIZE),
            document.window_position,
            dpi,
        );
        let opened = document.last_page.and_then(|id| document.page_index(id));
        let instance = GetModuleHandleW(null());
        if LoadLibraryExW(
            wide("Msftedit.dll").as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .is_null()
        {
            return Err(io::Error::last_os_error());
        }
        let class = wide("ToDoWindow");
        let icon_name = usize::from(APP_ICON) as *const u16;
        let icon = LoadImageW(
            instance,
            icon_name,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            0,
        ) as HICON;
        let small_icon = LoadImageW(
            instance,
            icon_name,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            0,
        ) as HICON;
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: icon,
            hIconSm: small_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(io::Error::last_os_error());
        }
        let window = CreateWindowExW(
            WS_EX_APPWINDOW,
            class.as_ptr(),
            wide("ToDo").as_ptr(),
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        disable_system_frame(window);
        let edit = CreateWindowExW(
            0,
            wide("RICHEDIT50W").as_ptr(),
            null(),
            WS_CHILD | ES_AUTOHSCROLL as u32,
            0,
            0,
            0,
            0,
            window,
            null_mut(),
            instance,
            null(),
        );
        if edit.is_null() {
            return Err(io::Error::last_os_error());
        }
        if document.always_on_top {
            set_topmost(window, true)?;
        }
        editor::initialize(edit);
        let shortcut = if document.global_shortcut {
            match hotkey::Hook::install(window, document.shortcut_key) {
                Ok(hook) => Some(hook),
                Err(error) => {
                    alert(
                        window,
                        &format!(
                            "{}\n\n{error}",
                            document.language.text(
                                "Глобальную клавишу включить не удалось.",
                                "Could not enable the global shortcut."
                            )
                        ),
                    );
                    None
                }
            }
        } else {
            None
        };
        APP.with(|state| {
            *state.borrow_mut() = Some(App {
                window,
                edit,
                icon: small_icon,
                font: make_font(17 * dpi / 96),
                small: make_font(14 * dpi / 96),
                dpi,
                document,
                storage,
                draft: None,
                screen: opened.map_or(Screen::Overview, Screen::Page),
                before_settings: Screen::Overview,
                settings_selection: (0, 0),
                overview_selected: opened.unwrap_or(0),
                selected: 0,
                scroll: 0,
                wheel: 0,
                shortcut,
                last_window_bounds: bounds,
                deletions: Vec::new(),
            });
        });
        ShowWindow(window, SW_SHOW);
        SetFocus(window);
        let mut msg: MSG = zeroed();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err(io::Error::last_os_error()),
                0 => break,
                _ => (),
            }
            if msg.message == WM_KEYDOWN
                && (msg.hwnd == window || msg.hwnd == edit)
                && APP.with(|state| state.borrow_mut().as_mut().is_some_and(|app| app.key(&msg)))
            {
                continue;
            }
            if msg.hwnd == edit && msg.message == WM_CHAR && editor::pair(edit, msg.wParam as u16) {
                continue;
            }
            if msg.hwnd == window
                && msg.message == WM_CHAR
                && APP.with(|state| {
                    state
                        .borrow_mut()
                        .as_mut()
                        .is_some_and(|app| app.type_in_item(&msg))
                })
            {
                continue;
            }
            if msg.hwnd == edit && msg.message == WM_PASTE {
                editor::paste(edit);
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.with(|state| state.borrow_mut().take());
    }
    Ok(())
}

struct OleGuard;

impl Drop for OleGuard {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

unsafe fn make_font(size: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FIXED_PITCH as u32 | FF_MODERN as u32,
            wide("Consolas").as_ptr(),
        )
    }
}
