//! Windows thread-local IMM32 / keyboard-layout snapshot reader and
//! `WH_CALLWNDPROC` notification hook.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

use crate::SnapshotCallback;
use crate::classify::{InputSourceSnapshot, snapshot_from_windows};

const WH_CALLWNDPROC: i32 = 4;
const WM_INPUTLANGCHANGE: u32 = 0x0051;
const WM_IME_NOTIFY: u32 = 0x0282;
const IMN_OPENCANDIDATE: usize = 0x0005;
const IMN_SETCONVERSIONMODE: usize = 0x0006;
const IMN_SETOPENSTATUS: usize = 0x0008;

type HookProc = unsafe extern "system" fn(code: i32, wparam: usize, lparam: isize) -> isize;

#[repr(C)]
struct CwpStruct {
    lparam: isize,
    wparam: usize,
    message: u32,
    hwnd: *mut c_void,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, process_id: *mut u32) -> u32;
    fn GetKeyboardLayout(id_thread: u32) -> *mut c_void;
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: HookProc,
        hmod: *mut c_void,
        dw_thread_id: u32,
    ) -> *mut c_void;
    fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
    fn CallNextHookEx(hhk: *mut c_void, n_code: i32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: *mut c_void) -> *mut c_void;
    fn ImmReleaseContext(hwnd: *mut c_void, himc: *mut c_void) -> i32;
    fn ImmGetOpenStatus(himc: *mut c_void) -> i32;
    fn ImmGetConversionStatus(himc: *mut c_void, conversion: *mut u32, sentence: *mut u32) -> i32;
}

fn snapshot_for_hwnd(hwnd: *mut c_void) -> Option<InputSourceSnapshot> {
    // SAFETY: Win32 layout and IMM32 queries are safe for a possibly-null `HWND` on the UI thread;
    // when `ImmGetContext` returns non-null, it is paired unconditionally with `ImmReleaseContext`.
    unsafe {
        let tid = if hwnd.is_null() {
            GetCurrentThreadId()
        } else {
            let t = GetWindowThreadProcessId(hwnd, ptr::null_mut());
            if t == 0 { GetCurrentThreadId() } else { t }
        };
        let hkl = GetKeyboardLayout(tid);
        let lang_id = (hkl as usize & 0xFFFF) as u16;
        let (imm_open, imm_conversion) = if hwnd.is_null() {
            (None, None)
        } else {
            let himc = ImmGetContext(hwnd);
            if himc.is_null() {
                (None, None)
            } else {
                let open = ImmGetOpenStatus(himc) != 0;
                let mut conv: u32 = 0;
                let mut sent: u32 = 0;
                let conv_opt =
                    (ImmGetConversionStatus(himc, &mut conv, &mut sent) != 0).then_some(conv);
                let _ = ImmReleaseContext(hwnd, himc);
                (Some(open), conv_opt)
            }
        };
        Some(snapshot_from_windows(lang_id, imm_open, imm_conversion))
    }
}

pub(crate) fn current_snapshot() -> Option<InputSourceSnapshot> {
    // SAFETY: `GetForegroundWindow` takes no arguments.
    let hwnd = unsafe { GetForegroundWindow() };
    snapshot_for_hwnd(hwnd)
}

struct HookRegistry {
    hook: *mut c_void,
    next_id: u64,
    subscribers: Vec<(u64, SnapshotCallback)>,
}

thread_local! {
    static HOOK_REGISTRY: RefCell<Option<HookRegistry>> = const { RefCell::new(None) };
}

unsafe extern "system" fn hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 && lparam != 0 {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: when `code >= 0`, Win32 guarantees `lparam` points to a live `CWPSTRUCT`.
            let cwp = unsafe { &*(lparam as *const CwpStruct) };
            let relevant = cwp.message == WM_INPUTLANGCHANGE
                || (cwp.message == WM_IME_NOTIFY
                    && matches!(
                        cwp.wparam,
                        IMN_OPENCANDIDATE | IMN_SETCONVERSIONMODE | IMN_SETOPENSTATUS
                    ));
            if !relevant {
                return;
            }
            let Some(snapshot) = snapshot_for_hwnd(cwp.hwnd) else {
                return;
            };
            let callbacks: Vec<SnapshotCallback> = HOOK_REGISTRY.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|r| r.subscribers.iter().map(|(_, cb)| cb.clone()).collect())
                    .unwrap_or_default()
            });
            for cb in callbacks {
                cb(snapshot.clone());
            }
        }));
    }
    // SAFETY: always chain to the next hook in the current thread's hook chain.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}

pub(crate) struct WindowsWatcher {
    id: u64,
}

impl WindowsWatcher {
    pub(crate) fn start(on_change: SnapshotCallback) -> Option<Self> {
        HOOK_REGISTRY.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                // SAFETY: installs a thread-scoped `WH_CALLWNDPROC` hook on the caller's UI thread.
                let hook = unsafe {
                    SetWindowsHookExW(
                        WH_CALLWNDPROC,
                        hook_proc,
                        ptr::null_mut(),
                        GetCurrentThreadId(),
                    )
                };
                if hook.is_null() {
                    return None;
                }
                *slot = Some(HookRegistry {
                    hook,
                    next_id: 1,
                    subscribers: Vec::new(),
                });
            }
            let reg = slot.as_mut()?;
            let id = reg.next_id;
            reg.next_id = reg.next_id.saturating_add(1);
            reg.subscribers.push((id, on_change));
            Some(Self { id })
        })
    }
}

impl Drop for WindowsWatcher {
    fn drop(&mut self) {
        HOOK_REGISTRY.with(|cell| {
            let mut slot = cell.borrow_mut();
            let Some(reg) = slot.as_mut() else {
                return;
            };
            reg.subscribers.retain(|(sid, _)| *sid != self.id);
            if reg.subscribers.is_empty() {
                let hook = reg.hook;
                *slot = None;
                if !hook.is_null() {
                    // SAFETY: `hook` was returned by `SetWindowsHookExW` on this same UI thread.
                    unsafe {
                        let _ = UnhookWindowsHookEx(hook);
                    }
                }
            }
        });
    }
}
