use super::{App, BACKGROUND, Draft, MUTED, PALETTE, SELECTED, Screen, TEXT, colorref, rect, wide};
use std::mem::zeroed;
use todo::model::{Language, Page, ShortcutKey};
use windows_sys::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx};

const FRAME: COLORREF = 0x393633;

impl App {
    pub(super) fn paint(&self) {
        unsafe {
            let mut info: PAINTSTRUCT = zeroed();
            let target = BeginPaint(self.window, &mut info);
            let bounds = self.client();
            let buffer = CreateCompatibleDC(target);
            let bitmap = CreateCompatibleBitmap(target, bounds.right, bounds.bottom);
            if !buffer.is_null() && !bitmap.is_null() {
                let previous = SelectObject(buffer, bitmap);
                self.draw(buffer, bounds);
                let area = info.rcPaint;
                BitBlt(
                    target,
                    area.left,
                    area.top,
                    area.right - area.left,
                    area.bottom - area.top,
                    buffer,
                    area.left,
                    area.top,
                    SRCCOPY,
                );
                SelectObject(buffer, previous);
            } else {
                self.draw(target, bounds);
            }
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            if !buffer.is_null() {
                DeleteDC(buffer);
            }
            EndPaint(self.window, &info);
        }
    }

    pub(super) fn draw(&self, dc: HDC, bounds: RECT) {
        let px = |n| self.px(n);
        let painter = Painter {
            dc,
            font: self.font,
            small: self.small,
        };
        unsafe { SetBkMode(dc, TRANSPARENT as i32) };
        painter.fill(bounds, BACKGROUND);
        painter.fill(rect(px(1), px(1), bounds.right - px(1), px(28)), SELECTED);
        let title_x = if self.icon.is_null() {
            px(12)
        } else {
            unsafe {
                DrawIconEx(
                    dc,
                    px(10),
                    px(7),
                    self.icon,
                    px(16),
                    px(16),
                    0,
                    std::ptr::null_mut(),
                    DI_NORMAL,
                )
            };
            px(31)
        };
        painter.text(
            "ToDo",
            rect(title_x, px(4), self.caption_start(), px(23)),
            MUTED,
            true,
        );

        for (index, title) in ["[^]", "[=]", "[-]", "[x]"].into_iter().enumerate() {
            let mut bounds = self.caption_button(index as i32);
            bounds.left += px(4);
            let active = (index == 0 && self.document.always_on_top)
                || (index == 1 && self.screen == Screen::Settings);
            painter.text(
                title,
                bounds,
                if active { self.accent() } else { TEXT },
                true,
            );
        }

        let right = bounds.right - px(12);
        match self.screen {
            Screen::Overview => {
                painter.text(
                    self.label("Список задач", "Task list"),
                    rect(px(12), px(30), right - px(44), px(27)),
                    TEXT,
                    false,
                );
                painter.text(
                    "[+]",
                    rect(bounds.right - px(43), px(30), right, px(27)),
                    self.accent(),
                    false,
                );
                self.draw_overview(&painter, right);
            }
            Screen::Page(_) => {
                painter.text(
                    "[<]",
                    rect(px(12), px(30), px(45), px(27)),
                    self.accent(),
                    false,
                );
                if let Some(page) = self.view_page() {
                    if !matches!(self.draft, Some(Draft::Title { .. })) {
                        painter.text(
                            &page.title,
                            rect(px(49), px(30), right, px(27)),
                            TEXT,
                            false,
                        );
                    }
                    self.draw_page(&painter, right, page);
                }
            }
            Screen::Settings => {
                painter.text(
                    "[<]",
                    rect(px(12), px(30), px(45), px(27)),
                    self.accent(),
                    false,
                );
                painter.text(
                    self.label("Настройки", "Settings"),
                    rect(px(49), px(30), right, px(27)),
                    TEXT,
                    false,
                );
                self.draw_settings(&painter, right);
            }
            Screen::Shortcut => {
                painter.text(
                    "[<]",
                    rect(px(12), px(30), px(45), px(27)),
                    self.accent(),
                    false,
                );
                painter.text(
                    self.label("Клавиша вызова", "Global shortcut"),
                    rect(px(49), px(30), right, px(27)),
                    TEXT,
                    false,
                );
                painter.text(
                    "Ctrl+Shift +",
                    rect(px(14), px(65), right, px(21)),
                    MUTED,
                    true,
                );
                for (index, key) in ShortcutKey::OPTIONS.into_iter().enumerate() {
                    let bounds = self.shortcut_option(index);
                    let active = self.document.shortcut_key == key;
                    if active {
                        painter.fill(bounds, SELECTED);
                    }
                    painter.text(
                        &format!("[{}]", key.label(self.document.language)),
                        rect(bounds.left + px(4), bounds.top, bounds.right, px(24)),
                        if active { self.accent() } else { TEXT },
                        true,
                    );
                }
            }
        }
        painter.dashes(px(12), px(54), right, px(11));
        painter.frame(bounds, FRAME);
    }

    fn draw_overview(&self, painter: &Painter, right: i32) {
        let px = |n| self.px(n);
        let editing = self.draft_row();
        for index in self.scroll..self.count().min(self.scroll + self.visible()) {
            let y = self.row_y(index);
            if editing.unwrap_or(self.selected) == index {
                painter.fill(rect(px(9), y, right + px(3), px(26)), SELECTED);
                painter.text(">", rect(px(13), y, px(28), px(26)), self.accent(), false);
            }
            if editing != Some(index) {
                painter.text(
                    &self.document.pages[index].title,
                    rect(px(29), y, right, px(26)),
                    TEXT,
                    false,
                );
            }
            if index + 1 < self.count() {
                painter.dashes(px(12), y + px(26), right, px(8));
            }
        }
        if self.count() == 0 {
            painter.text(
                self.label("Создать страницу [+]", "Create a page [+]"),
                rect(px(12), self.row_top(), right, px(26)),
                MUTED,
                false,
            );
        }
    }

    fn draw_page(&self, painter: &Painter, right: i32, page: &Page) {
        let px = |n| self.px(n);
        let editing = self.draft_row();
        for (index, (row, item)) in page
            .rows()
            .enumerate()
            .skip(self.scroll)
            .take(self.visible())
        {
            let y = self.row_y(index);
            if editing.unwrap_or(self.selected) == index {
                painter.fill(rect(px(9), y, right + px(3), px(26)), SELECTED);
                painter.text(">", rect(px(13), y, px(28), px(26)), self.accent(), false);
            }
            let check = if item.done { "[x]" } else { "[ ]" };
            painter.text(
                check,
                rect(self.check_x(row), y, self.content_x(row), px(26)),
                if item.done { self.accent() } else { TEXT },
                false,
            );
            if editing == Some(index) {
                continue;
            }
            let x = self.content_x(row);
            painter.text(
                &item.text,
                rect(x, y, right, px(26)),
                if item.done { MUTED } else { TEXT },
                false,
            );
            if !item.comment.is_empty() {
                let comment_x = x + painter.width(&item.text, false) + px(11);
                painter.text(
                    &format!("// {}", item.comment),
                    rect(comment_x, y + px(1), right, px(26)),
                    MUTED,
                    true,
                );
            }
        }
        if page.tasks.is_empty() {
            painter.text(
                self.label("Задач пока нет · Enter", "No tasks yet · Enter"),
                rect(px(12), self.row_top(), right, px(26)),
                MUTED,
                false,
            );
        }
    }

    fn draw_settings(&self, painter: &Painter, right: i32) {
        let px = |n| self.px(n);
        let accent = self.accent();
        let y = px(64 + 19 * self.selected as i32);
        painter.text(">", rect(px(12), y, px(24), px(18)), accent, true);
        painter.text(
            self.label("Язык", "Language"),
            rect(px(26), px(64), px(101), px(18)),
            TEXT,
            true,
        );
        for (language, title, x) in [(Language::Ru, "[RU]", 102), (Language::En, "[EN]", 145)] {
            let active = self.document.language == language;
            let bounds = rect(px(x), px(64), px(x + 40), px(18));
            if active {
                painter.fill(bounds, SELECTED);
            }
            painter.text(
                title,
                rect(px(x + 4), px(64), bounds.right, px(18)),
                if active { accent } else { MUTED },
                true,
            );
        }
        let enabled = self.shortcut.is_some();
        let status = if enabled { "[x]" } else { "[ ]" };
        let text = self.label("Вызов", "Show");
        let key = self.document.shortcut_key.label(self.document.language);
        painter.text(
            &format!("{status} {text} Ctrl+Shift+{key} >"),
            rect(px(26), px(83), right, px(18)),
            if enabled { accent } else { MUTED },
            true,
        );
        painter.text(
            self.label("Цвет", "Color"),
            rect(px(23), px(102), px(64), px(18)),
            TEXT,
            true,
        );
        let selected = self.accent_index();
        for (index, rgb) in PALETTE.into_iter().enumerate() {
            let swatch = self.swatch(index);
            painter.fill(swatch, colorref(rgb));
            if index == selected {
                let border = RECT {
                    left: swatch.left - 1,
                    top: swatch.top - 1,
                    right: swatch.right + 1,
                    bottom: swatch.bottom + 1,
                };
                painter.frame(border, TEXT);
            } else {
                painter.frame(swatch, FRAME);
            }
        }
    }
}

struct Painter {
    dc: HDC,
    font: HFONT,
    small: HFONT,
}

impl Painter {
    fn fill(&self, bounds: RECT, color: COLORREF) {
        unsafe {
            SetDCBrushColor(self.dc, color);
            FillRect(self.dc, &bounds, GetStockObject(DC_BRUSH));
        }
    }

    fn frame(&self, bounds: RECT, color: COLORREF) {
        unsafe {
            SetDCBrushColor(self.dc, color);
            FrameRect(self.dc, &bounds, GetStockObject(DC_BRUSH));
        }
    }

    fn text(&self, value: &str, mut bounds: RECT, color: COLORREF, small: bool) {
        if value.is_empty() || bounds.left >= bounds.right {
            return;
        }
        let value = wide(value);
        unsafe {
            let previous = SelectObject(self.dc, if small { self.small } else { self.font });
            SetTextColor(self.dc, color);
            DrawTextW(
                self.dc,
                value.as_ptr(),
                (value.len() - 1) as i32,
                &mut bounds,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(self.dc, previous);
        }
    }

    fn width(&self, value: &str, small: bool) -> i32 {
        let value = wide(value);
        let mut size = SIZE { cx: 0, cy: 0 };
        unsafe {
            let previous = SelectObject(self.dc, if small { self.small } else { self.font });
            GetTextExtentPoint32W(self.dc, value.as_ptr(), (value.len() - 1) as i32, &mut size);
            SelectObject(self.dc, previous);
        }
        size.cx
    }

    fn dashes(&self, x: i32, y: i32, right: i32, height: i32) {
        let count = ((right - x) / self.width("-", true).max(1)).max(0) as usize;
        self.text(&"-".repeat(count), rect(x, y, right, height), MUTED, true);
    }
}
