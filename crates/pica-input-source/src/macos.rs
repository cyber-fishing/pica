//! macOS main-thread HIToolbox TIS snapshot reader and notification watcher.
//!
//! All calls stay strictly on the AppKit main thread (`pthread_main_np() != 0`)
//! and require zero OS permissions or private APIs.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

use crate::SnapshotCallback;
use crate::classify::{InputSourceSnapshot, snapshot_from_macos};

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NOTIFICATION_DELIVER_IMMEDIATELY: isize = 4;

type CFNotificationCallback = extern "C" fn(
    center: *mut c_void,
    observer: *mut c_void,
    name: *const c_void,
    object: *const c_void,
    user_info: *const c_void,
);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
    static kTISPropertyInputSourceID: *const c_void;
    static kTISPropertyInputSourceIsASCIICapable: *const c_void;
    static kTISPropertyInputSourceLanguages: *const c_void;
    static kTISPropertyInputSourceType: *const c_void;
    static kTISTypeKeyboardInputMode: *const c_void;
    static kTISTypeKeyboardInputMethodWithoutModes: *const c_void;
    static kTISNotifySelectedKeyboardInputSourceChanged: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: *const c_void);
    fn CFEqual(a: *const c_void, b: *const c_void) -> u8;
    fn CFBooleanGetValue(boolean: *const c_void) -> u8;
    fn CFStringGetLength(s: *const c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(s: *const c_void, buf: *mut c_char, buf_size: isize, encoding: u32)
    -> u8;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
    fn CFNotificationCenterGetDistributedCenter() -> *mut c_void;
    fn CFNotificationCenterGetLocalCenter() -> *mut c_void;
    fn CFNotificationCenterAddObserver(
        center: *mut c_void,
        observer: *const c_void,
        callback: CFNotificationCallback,
        name: *const c_void,
        object: *const c_void,
        suspension_behavior: isize,
    );
    fn CFNotificationCenterRemoveObserver(
        center: *mut c_void,
        observer: *const c_void,
        name: *const c_void,
        object: *const c_void,
    );
}

unsafe extern "C" {
    fn pthread_main_np() -> i32;
}

struct CfOwned(*const c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` holds a retained CoreFoundation object owned by this guard.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn is_main_thread() -> bool {
    // SAFETY: `pthread_main_np` takes no arguments and is safe on any thread.
    unsafe { pthread_main_np() != 0 }
}

unsafe fn cf_string_to_rust(cf_str: *const c_void) -> Option<String> {
    if cf_str.is_null() {
        return None;
    }
    // SAFETY: caller ensures `cf_str` is a valid non-null `CFStringRef` on the main thread.
    let len = unsafe { CFStringGetLength(cf_str) };
    if len < 0 {
        return None;
    }
    // SAFETY: `CFStringGetMaximumSizeForEncoding` is read-only on a valid `CFStringRef`.
    let max_bytes = unsafe { CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) };
    if max_bytes < 0 {
        return None;
    }
    let cap = usize::try_from(max_bytes).ok()?.checked_add(1)?;
    let mut buf = vec![0u8; cap];
    // SAFETY: `buf` is writable for `cap` bytes matching `buf_size`.
    let ok = unsafe {
        CFStringGetCString(
            cf_str,
            buf.as_mut_ptr().cast::<c_char>(),
            isize::try_from(cap).ok()?,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}

pub(crate) fn current_snapshot() -> Option<InputSourceSnapshot> {
    if !is_main_thread() {
        return None;
    }
    // SAFETY: called strictly on the AppKit main thread. `TISCopyCurrentKeyboardInputSource`
    // returns a retained reference wrapped immediately in `CfOwned` for balanced release.
    unsafe {
        let source = TISCopyCurrentKeyboardInputSource();
        if source.is_null() {
            return None;
        }
        let source = CfOwned(source);

        let id_ref = TISGetInputSourceProperty(source.0, kTISPropertyInputSourceID);
        let source_id = cf_string_to_rust(id_ref)?;

        let ascii_ref = TISGetInputSourceProperty(source.0, kTISPropertyInputSourceIsASCIICapable);
        let ascii_capable = !ascii_ref.is_null() && CFBooleanGetValue(ascii_ref) != 0;

        let langs_ref = TISGetInputSourceProperty(source.0, kTISPropertyInputSourceLanguages);
        let language = if !langs_ref.is_null() && CFArrayGetCount(langs_ref) > 0 {
            cf_string_to_rust(CFArrayGetValueAtIndex(langs_ref, 0))
        } else {
            None
        };

        let kind_ref = TISGetInputSourceProperty(source.0, kTISPropertyInputSourceType);
        let is_ime_type = !kind_ref.is_null()
            && (CFEqual(kind_ref, kTISTypeKeyboardInputMode) != 0
                || CFEqual(kind_ref, kTISTypeKeyboardInputMethodWithoutModes) != 0);

        Some(snapshot_from_macos(
            source_id,
            language,
            ascii_capable,
            is_ime_type,
        ))
    }
}

static OBSERVER_TOKEN: u8 = 0;

struct Registry {
    next_id: u64,
    subscribers: Vec<(u64, SnapshotCallback)>,
}

thread_local! {
    static REGISTRY: RefCell<Option<Registry>> = const { RefCell::new(None) };
}

extern "C" fn on_tis_notification(
    _center: *mut c_void,
    _observer: *mut c_void,
    _name: *const c_void,
    _object: *const c_void,
    _user_info: *const c_void,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !is_main_thread() {
            return;
        }
        let Some(snapshot) = current_snapshot() else {
            return;
        };
        let callbacks: Vec<SnapshotCallback> = REGISTRY.with(|cell| {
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

fn observer_ptr() -> *const c_void {
    ptr::addr_of!(OBSERVER_TOKEN).cast::<c_void>()
}

fn register_centers() {
    let obs = observer_ptr();
    // SAFETY: invoked on the AppKit main thread only when transitioning 0 -> 1 subscriber.
    // `local_name` is released via `CfOwned` after `CFNotificationCenterAddObserver` retains it.
    unsafe {
        let dist = CFNotificationCenterGetDistributedCenter();
        if !dist.is_null() {
            CFNotificationCenterAddObserver(
                dist,
                obs,
                on_tis_notification,
                kTISNotifySelectedKeyboardInputSourceChanged,
                ptr::null(),
                K_CF_NOTIFICATION_DELIVER_IMMEDIATELY,
            );
        }
        let local = CFNotificationCenterGetLocalCenter();
        let name_ptr = CFStringCreateWithCString(
            ptr::null(),
            c"NSTextInputContextKeyboardSelectionDidChangeNotification".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        );
        let local_name = CfOwned(name_ptr);
        if !local.is_null() && !local_name.0.is_null() {
            CFNotificationCenterAddObserver(
                local,
                obs,
                on_tis_notification,
                local_name.0,
                ptr::null(),
                K_CF_NOTIFICATION_DELIVER_IMMEDIATELY,
            );
        }
    }
}

fn unregister_centers() {
    let obs = observer_ptr();
    // SAFETY: invoked on the AppKit main thread only when transitioning 1 -> 0 subscribers.
    unsafe {
        let dist = CFNotificationCenterGetDistributedCenter();
        if !dist.is_null() {
            CFNotificationCenterRemoveObserver(dist, obs, ptr::null(), ptr::null());
        }
        let local = CFNotificationCenterGetLocalCenter();
        if !local.is_null() {
            CFNotificationCenterRemoveObserver(local, obs, ptr::null(), ptr::null());
        }
    }
}

pub(crate) struct MacOsWatcher {
    id: u64,
}

impl MacOsWatcher {
    pub(crate) fn start(on_change: SnapshotCallback) -> Option<Self> {
        if !is_main_thread() {
            return None;
        }
        let (id, should_register) = REGISTRY.with(|cell| {
            let mut slot = cell.borrow_mut();
            let reg = slot.get_or_insert_with(|| Registry {
                next_id: 1,
                subscribers: Vec::new(),
            });
            let id = reg.next_id;
            reg.next_id = reg.next_id.saturating_add(1);
            let was_empty = reg.subscribers.is_empty();
            reg.subscribers.push((id, on_change));
            (id, was_empty)
        });
        if should_register {
            register_centers();
        }
        Some(Self { id })
    }
}

impl Drop for MacOsWatcher {
    fn drop(&mut self) {
        if !is_main_thread() {
            return;
        }
        let should_unregister = REGISTRY.with(|cell| {
            let mut slot = cell.borrow_mut();
            let Some(reg) = slot.as_mut() else {
                return false;
            };
            reg.subscribers.retain(|(sid, _)| *sid != self.id);
            let empty = reg.subscribers.is_empty();
            if empty {
                *slot = None;
            }
            empty
        });
        if should_unregister {
            unregister_centers();
        }
    }
}
