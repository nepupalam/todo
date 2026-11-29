use super::WM_SUMMON;
use std::cell::{Cell, RefCell};
use std::io;
use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};
use todo::model::ShortcutKey;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

thread_local! {
    static TARGET: RefCell<Option<(HWND, Arc<AtomicU32>)>> = const { RefCell::new(None) };
    static TRACKED: Cell<(u32, Press)> = const { Cell::new((0, Press::Up)) };
}

pub struct Hook {
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
    scan: Arc<AtomicU32>,
}

impl Hook {
    pub fn install(window: HWND, key: ShortcutKey) -> io::Result<Self> {
        let window = window as usize;
        let scan = Arc::new(AtomicU32::new(key.scan_code()));
        let worker_scan = Arc::clone(&scan);
        let (started, ready) = mpsc::sync_channel(0);
        let worker = thread::Builder::new()
            .name("todo-shortcut".into())
            .spawn(move || unsafe {
                let mut msg: MSG = zeroed();
                PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                TARGET.replace(Some((window as HWND, worker_scan)));
                let hook = SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(on_key),
                    GetModuleHandleW(std::ptr::null()),
                    0,
                );
                if hook.is_null() {
                    let _ = started.send(Err(io::Error::last_os_error()));
                    return;
                }
                if started.send(Ok(GetCurrentThreadId())).is_ok() {
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&msg);
                    }
                }
                UnhookWindowsHookEx(hook);
            })?;
        match ready.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                worker: Some(worker),
                scan,
            }),
            result => {
                let _ = worker.join();
                Err(result
                    .ok()
                    .and_then(Result::err)
                    .unwrap_or_else(|| io::Error::other("Keyboard hook thread stopped.")))
            }
        }
    }

    pub fn configure(&self, key: ShortcutKey) {
        self.scan.store(key.scan_code(), Ordering::Relaxed);
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

unsafe extern "system" fn on_key(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let key = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        let (window, scan) = TARGET.with(|target| {
            target
                .borrow()
                .as_ref()
                .map_or((null_mut(), 0), |(window, scan)| {
                    (*window, scan.load(Ordering::Relaxed))
                })
        });
        let (previous_scan, mut previous_press) = TRACKED.get();
        if previous_press != Press::Up && key.scanCode != previous_scan {
            return unsafe { CallNextHookEx(null_mut(), code, message, data) };
        }
        // Match the physical key independently of the current keyboard layout.
        if key.flags & LLKHF_EXTENDED == 0
            && (key.scanCode == scan
                || key.scanCode == previous_scan && previous_press != Press::Up)
        {
            if previous_scan != key.scanCode {
                previous_press = Press::Up;
            }
            let (state, handled) = previous_press.update(key.flags & LLKHF_UP != 0, || {
                // The hook runs before the state of this key changes. Only query its modifiers.
                let down = |modifier| unsafe { GetAsyncKeyState(i32::from(modifier)) < 0 };
                let chord = key.flags & LLKHF_ALTDOWN == 0 && is_chord(down);
                key.scanCode == scan
                    && chord
                    && unsafe { IsWindowEnabled(window) != 0 }
                    && unsafe { PostMessageW(window, WM_SUMMON, 0, 0) != 0 }
            });
            TRACKED.set((key.scanCode, state));
            if handled {
                return 1;
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

fn is_chord(down: impl Fn(u16) -> bool) -> bool {
    down(VK_CONTROL) && down(VK_SHIFT) && !down(VK_MENU) && !down(VK_LWIN) && !down(VK_RWIN)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Press {
    Up,
    PassedThrough,
    Captured,
}

impl Press {
    fn update(self, released: bool, summon: impl FnOnce() -> bool) -> (Self, bool) {
        match (self, released) {
            (state, true) => (Self::Up, state == Self::Captured),
            (Self::Up, false) if summon() => (Self::Captured, true),
            (Self::Up | Self::PassedThrough, false) => (Self::PassedThrough, false),
            (Self::Captured, false) => (Self::Captured, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Press, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, is_chord};

    #[test]
    fn only_ctrl_and_shift_enable_the_shortcut() {
        assert!(!is_chord(|_| false));
        assert!(!is_chord(|key| key == VK_CONTROL));
        assert!(!is_chord(|key| key == VK_SHIFT));
        assert!(is_chord(|key| [VK_CONTROL, VK_SHIFT].contains(&key)));
        for extra in [VK_MENU, VK_LWIN, VK_RWIN] {
            assert!(!is_chord(|key| [VK_CONTROL, VK_SHIFT, extra].contains(&key)));
        }
    }

    #[test]
    fn plain_press_and_all_its_repeats_pass_through() {
        let (state, consumed) = Press::Up.update(false, || false);
        assert!(!consumed);
        let (state, consumed) = state.update(false, || panic!("modifier added during key repeat"));
        assert!(!consumed);
        assert_eq!(state.update(true, || unreachable!()), (Press::Up, false));
    }

    #[test]
    fn a_chord_summons_once_until_the_physical_key_is_released() {
        let (state, consumed) = Press::Up.update(false, || true);
        assert!(consumed);
        assert_eq!(
            state.update(false, || unreachable!()),
            (Press::Captured, true)
        );
        assert_eq!(state.update(true, || unreachable!()), (Press::Up, true));
    }
}
