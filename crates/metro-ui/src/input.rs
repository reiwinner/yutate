//! Единая модель событий ввода (`WM_POINTER`, мышь, клавиатура, IME) и системный буфер обмена.
//! Динамически подгружает `imm32.dll` для предпросмотра IME-композиции, не расширяя белый список DLL.

use std::ffi::c_void;
use std::mem::{size_of, transmute};

use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, GlobalFree, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F11, VK_F5,
    VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};

use crate::types::Point;

const CF_UNICODETEXT: u32 = 13;
const GCS_COMPSTR: u32 = 0x0008;
const GCS_CURSORPOS: u32 = 0x0080;
const CFS_POINT: u32 = 0x0002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    Mouse,
    Touch,
    Pen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Primary,
    Secondary,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Modifiers {
    /// Считывает текущее состояние клавиш Ctrl/Shift/Alt из `user32.dll!GetKeyState`.
    pub fn current() -> Self {
        // SAFETY: `GetKeyState` — стандартный API `user32.dll` (Windows 2000+).
        unsafe {
            Self {
                ctrl: (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0,
                shift: (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0,
                alt: (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    Space,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F5,
    F11,
    /// Латинская буква в верхнем регистре (`'A'..='Z'`) или цифра (`'0'..='9'`) для горячих клавиш.
    AlphaNum(char),
    Slash,
    Other(u16),
}

impl Key {
    pub fn from_vk(vk: u16) -> Self {
        match vk {
            x if x == VK_RETURN.0 => Self::Enter,
            x if x == VK_ESCAPE.0 => Self::Escape,
            x if x == VK_BACK.0 => Self::Backspace,
            x if x == VK_DELETE.0 => Self::Delete,
            x if x == VK_TAB.0 => Self::Tab,
            x if x == VK_SPACE.0 => Self::Space,
            x if x == VK_LEFT.0 => Self::Left,
            x if x == VK_RIGHT.0 => Self::Right,
            x if x == VK_UP.0 => Self::Up,
            x if x == VK_DOWN.0 => Self::Down,
            x if x == VK_HOME.0 => Self::Home,
            x if x == VK_END.0 => Self::End,
            x if x == VK_PRIOR.0 => Self::PageUp,
            x if x == VK_NEXT.0 => Self::PageDown,
            x if x == VK_F5.0 => Self::F5,
            x if x == VK_F11.0 => Self::F11,
            0xBF => Self::Slash, // VK_OEM_2 ('/')
            0x30..=0x39 | 0x41..=0x5A => Self::AlphaNum(vk as u8 as char),
            other => Self::Other(other),
        }
    }
}

/// Единое событие ввода, передаваемое в `Page::on_input` в логических DIP-координатах.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    PointerDown {
        pos: Point,
        button: PointerButton,
        kind: PointerKind,
        pointer_id: u32,
        click_count: u8,
    },
    PointerMove {
        pos: Point,
        kind: PointerKind,
        pointer_id: u32,
    },
    PointerUp {
        pos: Point,
        button: PointerButton,
        kind: PointerKind,
        pointer_id: u32,
    },
    PointerCancel {
        pointer_id: u32,
    },
    MouseWheel {
        pos: Point,
        /// Горизонтальные щелчки колеса (>0 — вправо).
        delta_x: f32,
        /// Вертикальные щелчки колеса (>0 — вверх).
        delta_y: f32,
    },
    KeyDown {
        key: Key,
        modifiers: Modifiers,
        repeat: bool,
    },
    KeyUp {
        key: Key,
        modifiers: Modifiers,
    },
    /// Готовый введённый текст (из `WM_CHAR`, включая кириллицу и результат IME).
    TextInput(String),
    /// Промежуточная строка IME-композиции (показывается с подчёркиванием до подтверждения).
    ImeComposition {
        text: String,
        cursor: usize,
    },
    /// Завершение IME-композиции.
    ImeEnd,
}

/// Читает Unicode-текст из буфера обмена Windows (`user32.dll` + `kernel32.dll`).
pub fn read_clipboard_text() -> Option<String> {
    // SAFETY: стандартная последовательность OpenClipboard -> GetClipboardData -> GlobalLock -> Unlock -> Close.
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| -> Option<String> {
            let handle: HANDLE = GetClipboardData(CF_UNICODETEXT).ok()?;
            if handle.is_invalid() || handle.0.is_null() {
                return None;
            }
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            // Ограничиваем чтение разумным пределом (64 К символов), чтобы защита памяти не пострадала.
            let mut len = 0usize;
            while len < 65_536 && *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Записывает Unicode-текст в буфер обмена Windows (`user32.dll` + `kernel32.dll`).
pub fn write_clipboard_text(text: &str) -> bool {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * size_of::<u16>();

    // SAFETY: выделяем перемещаемый блок `GlobalAlloc(GMEM_MOVEABLE)`, копируем UTF-16 с нулём
    // и передаём владение системе через `SetClipboardData`. При ошибке освобождаем через `GlobalFree`.
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let ok = (|| -> bool {
            if EmptyClipboard().is_err() {
                return false;
            }
            let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
                return false;
            };
            let dst = GlobalLock(hglobal) as *mut u16;
            if dst.is_null() {
                let _ = GlobalFree(hglobal);
                return false;
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
            let _ = GlobalUnlock(hglobal);
            if SetClipboardData(CF_UNICODETEXT, HANDLE(hglobal.0)).is_err() {
                let _ = GlobalFree(hglobal);
                return false;
            }
            true
        })();
        let _ = CloseClipboard();
        ok
    }
}

/// Читает текущую промежуточную строку IME-композиции и позицию курсора через динамический `imm32.dll`
/// (без расширения таблицы импорта `.exe`; при отсутствии `imm32.dll` безопасно возвращает `None`).
pub(crate) fn query_ime_composition(hwnd: HWND) -> Option<(String, usize)> {
    type ImmGetContextFn = unsafe extern "system" fn(HWND) -> isize;
    type ImmReleaseContextFn = unsafe extern "system" fn(HWND, isize) -> i32;
    type ImmGetCompositionStringWFn =
        unsafe extern "system" fn(isize, u32, *mut c_void, u32) -> i32;

    // SAFETY: динамически загружаем `imm32.dll`, получаем контекст IME для валидного `hwnd`,
    // читаем `GCS_COMPSTR` и `GCS_CURSORPOS`, затем освобождаем контекст и библиотеку.
    unsafe {
        let module = LoadLibraryW(w!("imm32.dll")).ok()?;
        let res = (|| -> Option<(String, usize)> {
            let get_ctx: ImmGetContextFn = transmute(GetProcAddress(module, s!("ImmGetContext"))?);
            let rel_ctx: ImmReleaseContextFn =
                transmute(GetProcAddress(module, s!("ImmReleaseContext"))?);
            let get_str: ImmGetCompositionStringWFn =
                transmute(GetProcAddress(module, s!("ImmGetCompositionStringW"))?);

            let himc = get_ctx(hwnd);
            if himc == 0 {
                return None;
            }
            let byte_len = get_str(himc, GCS_COMPSTR, std::ptr::null_mut(), 0);
            let text = if byte_len > 0 && byte_len <= 4096 {
                let u16_len = (byte_len as usize) / 2;
                let mut buf = vec![0u16; u16_len];
                let copied = get_str(
                    himc,
                    GCS_COMPSTR,
                    buf.as_mut_ptr() as *mut c_void,
                    byte_len as u32,
                );
                if copied > 0 {
                    String::from_utf16_lossy(&buf[..(copied as usize / 2).min(u16_len)])
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            let cursor = get_str(himc, GCS_CURSORPOS, std::ptr::null_mut(), 0).max(0) as usize;
            let _ = rel_ctx(hwnd, himc);
            Some((text, cursor))
        })();
        let _ = FreeLibrary(module);
        res
    }
}

#[repr(C)]
struct CompositionForm {
    dw_style: u32,
    pt_current_pos: POINT,
    rc_area: windows::Win32::Foundation::RECT,
}

/// Устанавливает позицию окна кандидатов IME рядом с полем ввода (через динамический `imm32.dll`).
pub(crate) fn set_ime_position(hwnd: HWND, phys_x: i32, phys_y: i32) {
    type ImmGetContextFn = unsafe extern "system" fn(HWND) -> isize;
    type ImmReleaseContextFn = unsafe extern "system" fn(HWND, isize) -> i32;
    type ImmSetCompositionWindowFn =
        unsafe extern "system" fn(isize, *const CompositionForm) -> i32;

    // SAFETY: динамически загружаем `imm32.dll` и задаём `COMPOSITIONFORM` для `hwnd`.
    unsafe {
        let Ok(module) = LoadLibraryW(w!("imm32.dll")) else {
            return;
        };
        if let (Some(p_get), Some(p_rel), Some(p_set)) = (
            GetProcAddress(module, s!("ImmGetContext")),
            GetProcAddress(module, s!("ImmReleaseContext")),
            GetProcAddress(module, s!("ImmSetCompositionWindow")),
        ) {
            let get_ctx: ImmGetContextFn = transmute(p_get);
            let rel_ctx: ImmReleaseContextFn = transmute(p_rel);
            let set_win: ImmSetCompositionWindowFn = transmute(p_set);
            let himc = get_ctx(hwnd);
            if himc != 0 {
                let form = CompositionForm {
                    dw_style: CFS_POINT,
                    pt_current_pos: POINT {
                        x: phys_x,
                        y: phys_y,
                    },
                    rc_area: windows::Win32::Foundation::RECT::default(),
                };
                let _ = set_win(himc, &form);
                let _ = rel_ctx(hwnd, himc);
            }
        }
        let _ = FreeLibrary(module);
    }
}
