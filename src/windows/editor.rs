use super::{MUTED, SELECTED, TEXT, wide};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT};
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, MapWindowPoints};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::GUID;

const EM_SETSEL: u32 = 0xb1;
const EM_REPLACESEL: u32 = 0xc2;
const EM_CHARFROMPOS: u32 = 0xd7;
const EM_EXGETSEL: u32 = WM_USER + 52;
const EM_EXSETSEL: u32 = WM_USER + 55;
const EM_GETOLEINTERFACE: u32 = WM_USER + 60;
const EM_PASTESPECIAL: u32 = WM_USER + 64;
const EM_SETBKGNDCOLOR: u32 = WM_USER + 67;
const EM_SETCHARFORMAT: u32 = WM_USER + 68;
const EM_SETEVENTMASK: u32 = WM_USER + 69;
const EM_GETSCROLLPOS: u32 = WM_USER + 221;
const EM_SETSCROLLPOS: u32 = WM_USER + 222;
const ENM_CHANGE: LPARAM = 1;
const SCF_SELECTION: usize = 1;
const CFM_COLOR: u32 = 0x4000_0000;
const CFM_SIZE: u32 = 0x8000_0000;
const CFM_FACE: u32 = 0x2000_0000;
const CF_UNICODETEXT: usize = 13;
const TOM_SUSPEND: i32 = -9_999_995;
const TOM_RESUME: i32 = -9_999_994;
const IID_TEXT_DOCUMENT: GUID = GUID::from_u128(0x8cc497c0_a1df_11ce_8098_00aa0047be5d);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Range {
    start: i32,
    end: i32,
}

#[repr(C)]
#[derive(Default)]
struct CharFormat {
    size: u32,
    mask: u32,
    effects: u32,
    height: i32,
    offset: i32,
    color: COLORREF,
    charset: u8,
    pitch: u8,
    face: [u16; 32],
}

type ComPtr = *mut c_void;

// The IUnknown prefix is also used by the IRichEditOle object returned by the control.
#[repr(C)]
struct UnknownVTable {
    query: unsafe extern "system" fn(ComPtr, *const GUID, *mut ComPtr) -> i32,
    add_ref: unsafe extern "system" fn(ComPtr) -> u32,
    release: unsafe extern "system" fn(ComPtr) -> u32,
}

#[repr(C)]
struct TextDocumentVTable {
    base: UnknownVTable,
    before_undo: [*const c_void; 19],
    undo: unsafe extern "system" fn(ComPtr, i32, *mut i32) -> i32,
}

pub fn initialize(edit: HWND) {
    unsafe {
        SendMessageW(edit, EM_SETBKGNDCOLOR, 0, SELECTED as LPARAM);
        SendMessageW(edit, EM_SETEVENTMASK, 0, ENM_CHANGE);
        format(edit, 0, TEXT, 255, true);
    }
}

pub fn text(edit: HWND) -> String {
    String::from_utf16_lossy(&text_units(edit))
}

fn text_units(edit: HWND) -> Vec<u16> {
    unsafe {
        let mut buffer = vec![0; GetWindowTextLengthW(edit) as usize + 1];
        let length = GetWindowTextW(edit, buffer.as_mut_ptr(), buffer.len() as i32);
        buffer.truncate(length as usize);
        buffer
    }
}

pub fn begin(edit: HWND, value: &str, comment: bool) {
    unsafe {
        SetWindowTextW(edit, wide(value).as_ptr());
        ShowWindow(edit, SW_SHOW);
        SendMessageW(edit, EM_SETSEL, 0, -1);
    }
    highlight(edit, comment);
}

pub fn paste(edit: HWND) {
    unsafe { SendMessageW(edit, EM_PASTESPECIAL, CF_UNICODETEXT, 0) };
}

pub fn end(edit: HWND) {
    unsafe {
        let length = GetWindowTextLengthW(edit);
        select(
            edit,
            Range {
                start: length,
                end: length,
            },
        );
    }
}

pub fn place_caret(window: HWND, edit: HWND, mut point: POINT) {
    unsafe {
        MapWindowPoints(window, edit, &mut point, 1);
        let mut bounds = super::rect(0, 0, 0, 0);
        GetClientRect(edit, &mut bounds);
        point.x = point.x.clamp(0, (bounds.right - 1).max(0));
        point.y = point.y.clamp(0, (bounds.bottom - 1).max(0));
        let length = GetWindowTextLengthW(edit);
        let index = SendMessageW(edit, EM_CHARFROMPOS, 0, (&point as *const POINT) as LPARAM);
        let index = if (0..=length as isize).contains(&index) {
            index as i32
        } else {
            length
        };
        select(
            edit,
            Range {
                start: index,
                end: index,
            },
        );
    }
}

fn selection(edit: HWND) -> Range {
    let mut range = Range::default();
    unsafe { SendMessageW(edit, EM_EXGETSEL, 0, (&mut range as *mut Range) as LPARAM) };
    range
}

unsafe fn select(edit: HWND, range: Range) {
    unsafe { SendMessageW(edit, EM_EXSETSEL, 0, (&range as *const Range) as LPARAM) };
}

pub fn pair(edit: HWND, character: u16) -> bool {
    let close = match character {
        34 => 34,
        40 => 41,
        91 => 93,
        123 => 125,
        _ => return false,
    };
    let range = selection(edit);
    let units = text_units(edit);
    let start = (range.start.max(0) as usize).min(units.len());
    let end = (range.end.max(0) as usize).clamp(start, units.len());
    if start == end && character != 34 {
        return false;
    }
    unsafe {
        if start == end && units.get(start) == Some(&close) {
            select(
                edit,
                Range {
                    start: start as i32 + 1,
                    end: start as i32 + 1,
                },
            );
        } else {
            let wrapped: Vec<_> = std::iter::once(character)
                .chain(units[start..end].iter().copied())
                .chain([close, 0])
                .collect();
            SendMessageW(edit, EM_REPLACESEL, 1, wrapped.as_ptr() as LPARAM);
            select(
                edit,
                Range {
                    start: start as i32 + 1,
                    end: end as i32 + 1,
                },
            );
        }
    }
    true
}

pub fn highlight(edit: HWND, comment: bool) {
    let units = text_units(edit);
    let end = units.len() as i32;
    let split = comment
        .then(|| units.windows(2).position(|pair| pair == [47, 47]))
        .flatten()
        .map_or(end, |offset| offset as i32);
    let selection = selection(edit);
    let mut scroll = POINT { x: 0, y: 0 };
    unsafe {
        let mut ole: ComPtr = null_mut();
        SendMessageW(
            edit,
            EM_GETOLEINTERFACE,
            0,
            (&mut ole as *mut ComPtr) as LPARAM,
        );
        if ole.is_null() {
            return;
        }
        let mut document: ComPtr = null_mut();
        let unknown = *ole.cast::<*const UnknownVTable>();
        ((*unknown).query)(ole, &IID_TEXT_DOCUMENT, &mut document);
        ((*unknown).release)(ole);
        if document.is_null() {
            return;
        }
        // Keep syntax formatting out of the user's text undo history.
        let methods = *document.cast::<*const TextDocumentVTable>();
        ((*methods).undo)(document, TOM_SUSPEND, null_mut());
        SendMessageW(edit, WM_SETREDRAW, 0, 0);
        let previous_mask = SendMessageW(edit, EM_SETEVENTMASK, 0, 0);
        SendMessageW(
            edit,
            EM_GETSCROLLPOS,
            0,
            (&mut scroll as *mut POINT) as LPARAM,
        );
        select(
            edit,
            Range {
                start: 0,
                end: split,
            },
        );
        format(edit, SCF_SELECTION, TEXT, 255, false);
        if split < end {
            select(edit, Range { start: split, end });
            format(edit, SCF_SELECTION, MUTED, 210, false);
        }
        select(edit, selection);
        if selection.start == selection.end {
            let in_comment = split < end && selection.start >= split;
            let (color, height) = if in_comment {
                (MUTED, 210)
            } else {
                (TEXT, 255)
            };
            format(edit, SCF_SELECTION, color, height, false);
        }
        SendMessageW(
            edit,
            EM_SETSCROLLPOS,
            0,
            (&scroll as *const POINT) as LPARAM,
        );
        SendMessageW(edit, EM_SETEVENTMASK, 0, previous_mask);
        SendMessageW(edit, WM_SETREDRAW, 1, 0);
        ((*methods).undo)(document, TOM_RESUME, null_mut());
        ((*methods).base.release)(document);
        InvalidateRect(edit, null(), 0);
    }
}

unsafe fn format(edit: HWND, scope: usize, color: COLORREF, height: i32, face: bool) {
    let mut format = CharFormat {
        size: size_of::<CharFormat>() as u32,
        mask: CFM_COLOR | CFM_SIZE,
        height,
        color,
        ..CharFormat::default()
    };
    if face {
        format.mask |= CFM_FACE;
        for (slot, ch) in format.face.iter_mut().zip("Consolas".encode_utf16()) {
            *slot = ch;
        }
    }
    unsafe {
        SendMessageW(
            edit,
            EM_SETCHARFORMAT,
            scope,
            (&format as *const CharFormat) as LPARAM,
        )
    };
}
