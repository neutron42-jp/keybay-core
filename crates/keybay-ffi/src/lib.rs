use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Once};

use keybay_host::{
    KeybayEngine, default_config_dir, default_control_socket_path, start_control_server,
};
use keybay_kernel::{LayoutHint, Modifiers, PreeditRender, RawKeyEvent, RenderSnapshot};
use tracing::error;

static INIT_TRACING: Once = Once::new();

pub type KeybayWakeupFn = extern "C" fn(session_id: u64, user_data: *mut c_void);

pub struct KeybayEngineHandle {
    engine: Arc<KeybayEngine>,
}

pub struct KeybaySessionHandle {
    engine: Arc<KeybayEngine>,
    session_id: u64,
}

#[repr(C)]
pub struct KeybayKeyEvent {
    pub keysym: u32,
    pub keycode: u32,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_key: bool,
    pub is_release: bool,
    pub is_repeat: bool,
    pub timestamp_ms: u64,
    pub utf8: *const c_char,
}

#[repr(C)]
pub struct KeybayStyledSpan {
    pub text: *mut c_char,
    pub highlight: bool,
    pub underline: bool,
}

#[repr(C)]
pub struct KeybayPreeditRender {
    pub present: bool,
    pub spans: *mut KeybayStyledSpan,
    pub span_count: usize,
    pub cursor_byte: usize,
}

#[repr(C)]
pub struct KeybayCandidateItem {
    pub text: *mut c_char,
    pub comment: *mut c_char,
    pub has_id: bool,
    pub id: i32,
}

#[repr(C)]
pub enum KeybayLayoutHint {
    NotSet = 0,
    Vertical = 1,
    Horizontal = 2,
}

#[repr(C)]
pub struct KeybayCandidateListRender {
    pub present: bool,
    pub items: *mut KeybayCandidateItem,
    pub item_count: usize,
    pub has_cursor: bool,
    pub cursor_index: usize,
    pub page_size: u32,
    pub layout_hint: KeybayLayoutHint,
    pub selection_labels: *mut *mut c_char,
    pub label_count: usize,
    pub has_total_count: bool,
    pub total_count: u32,
    pub page_offset: u32,
    pub has_prev: bool,
    pub has_next: bool,
}

#[repr(C)]
pub struct KeybayDeletionRange {
    pub present: bool,
    pub offset: i32,
    pub length: u32,
}

#[repr(C)]
pub struct KeybayRenderSnapshot {
    pub consumed: bool,
    pub epoch: u64,
    pub commit_text: *mut c_char,
    pub deletion_range: KeybayDeletionRange,
    pub client_preedit: KeybayPreeditRender,
    pub popup_preedit: KeybayPreeditRender,
    pub aux_up: *mut c_char,
    pub aux_down: *mut c_char,
    pub aux_auto_hide_ms: u32,
    pub candidates: KeybayCandidateListRender,
    pub _internal: *mut c_void,
}

struct SnapshotAllocations {
    strings: Vec<CString>,
    client_spans: Vec<KeybayStyledSpan>,
    popup_spans: Vec<KeybayStyledSpan>,
    candidate_items: Vec<KeybayCandidateItem>,
    label_ptrs: Vec<*mut c_char>,
}

impl SnapshotAllocations {
    fn alloc_str(&mut self, s: &str) -> *mut c_char {
        let sanitized = s.replace('\0', "");
        let cstr = CString::new(sanitized).unwrap_or_default();
        let ptr = cstr.as_ptr() as *mut c_char;
        self.strings.push(cstr);
        ptr
    }

    fn alloc_opt_str(&mut self, opt: Option<&str>) -> *mut c_char {
        match opt {
            Some(s) => self.alloc_str(s),
            None => ptr::null_mut(),
        }
    }
}

fn build_preedit_c(
    pre: Option<&PreeditRender>,
    alloc: &mut SnapshotAllocations,
    is_client: bool,
) -> KeybayPreeditRender {
    let Some(p) = pre else {
        return KeybayPreeditRender {
            present: false,
            spans: ptr::null_mut(),
            span_count: 0,
            cursor_byte: 0,
        };
    };
    let mut vec = Vec::with_capacity(p.spans.len());
    for sp in &p.spans {
        vec.push(KeybayStyledSpan {
            text: alloc.alloc_str(&sp.text),
            highlight: sp.highlight,
            underline: sp.underline,
        });
    }
    let span_count = vec.len();
    let ptr = if is_client {
        alloc.client_spans = vec;
        alloc.client_spans.as_mut_ptr()
    } else {
        alloc.popup_spans = vec;
        alloc.popup_spans.as_mut_ptr()
    };
    KeybayPreeditRender {
        present: true,
        spans: ptr,
        span_count,
        cursor_byte: p.cursor_byte,
    }
}

fn snapshot_to_c(snap: RenderSnapshot) -> *mut KeybayRenderSnapshot {
    let mut alloc = Box::new(SnapshotAllocations {
        strings: Vec::new(),
        client_spans: Vec::new(),
        popup_spans: Vec::new(),
        candidate_items: Vec::new(),
        label_ptrs: Vec::new(),
    });

    let commit_text = alloc.alloc_opt_str(snap.commit_text.as_deref());
    let aux_up = alloc.alloc_opt_str(snap.aux_up.as_deref());
    let aux_down = alloc.alloc_opt_str(snap.aux_down.as_deref());
    let client_preedit = build_preedit_c(snap.client_preedit.as_ref(), &mut alloc, true);
    let popup_preedit = build_preedit_c(snap.popup_preedit.as_ref(), &mut alloc, false);

    let candidates = if let Some(cands) = snap.candidates {
        for item in &cands.items {
            let text_ptr = alloc.alloc_str(&item.text);
            let comment_ptr = alloc.alloc_opt_str(item.comment.as_deref());
            alloc.candidate_items.push(KeybayCandidateItem {
                text: text_ptr,
                comment: comment_ptr,
                has_id: item.id.is_some(),
                id: item.id.unwrap_or(0),
            });
        }
        for lbl in &cands.selection_labels {
            let ptr = alloc.alloc_str(lbl);
            alloc.label_ptrs.push(ptr);
        }
        let hint = match cands.layout_hint {
            LayoutHint::NotSet => KeybayLayoutHint::NotSet,
            LayoutHint::Vertical => KeybayLayoutHint::Vertical,
            LayoutHint::Horizontal => KeybayLayoutHint::Horizontal,
        };
        KeybayCandidateListRender {
            present: true,
            items: alloc.candidate_items.as_mut_ptr(),
            item_count: alloc.candidate_items.len(),
            has_cursor: cands.cursor_index.is_some(),
            cursor_index: cands.cursor_index.unwrap_or(0),
            page_size: cands.page_size,
            layout_hint: hint,
            selection_labels: alloc.label_ptrs.as_mut_ptr(),
            label_count: alloc.label_ptrs.len(),
            has_total_count: cands.total_count.is_some(),
            total_count: cands.total_count.unwrap_or(0),
            page_offset: cands.page_offset,
            has_prev: cands.has_prev.unwrap_or(false),
            has_next: cands.has_next.unwrap_or(false),
        }
    } else {
        KeybayCandidateListRender {
            present: false,
            items: ptr::null_mut(),
            item_count: 0,
            has_cursor: false,
            cursor_index: 0,
            page_size: 9,
            layout_hint: KeybayLayoutHint::NotSet,
            selection_labels: ptr::null_mut(),
            label_count: 0,
            has_total_count: false,
            total_count: 0,
            page_offset: 0,
            has_prev: false,
            has_next: false,
        }
    };

    let deletion_range = match snap.deletion_range {
        Some(dr) => KeybayDeletionRange {
            present: true,
            offset: dr.offset,
            length: dr.length,
        },
        None => KeybayDeletionRange {
            present: false,
            offset: 0,
            length: 0,
        },
    };

    let internal_ptr = Box::into_raw(alloc) as *mut c_void;
    let out = Box::new(KeybayRenderSnapshot {
        consumed: snap.consumed,
        epoch: snap.epoch,
        commit_text,
        deletion_range,
        client_preedit,
        popup_preedit,
        aux_up,
        aux_down,
        aux_auto_hide_ms: snap.aux_auto_hide_ms,
        candidates,
        _internal: internal_ptr,
    });
    Box::into_raw(out)
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_engine_new(
    config_dir: *const c_char,
    wakeup_cb: Option<KeybayWakeupFn>,
    user_data: *mut c_void,
) -> *mut KeybayEngineHandle {
    keybay_engine_new_with_options(config_dir, wakeup_cb, user_data, true)
}

fn keybay_engine_new_with_options(
    config_dir: *const c_char,
    wakeup_cb: Option<KeybayWakeupFn>,
    user_data: *mut c_void,
    with_control_server: bool,
) -> *mut KeybayEngineHandle {
    INIT_TRACING.call_once(|| {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .try_init();
    });

    let cfg_path = if config_dir.is_null() {
        default_config_dir()
    } else {
        let s = unsafe { CStr::from_ptr(config_dir) }.to_string_lossy();
        if s.is_empty() {
            default_config_dir()
        } else {
            PathBuf::from(s.as_ref())
        }
    };

    let user_data_usize = user_data as usize;
    let cb = wakeup_cb.map(|f| -> keybay_host::WakeupCallback {
        Arc::new(move |session_id| {
            f(session_id, user_data_usize as *mut c_void);
        })
    });

    match KeybayEngine::new(cfg_path, cb) {
        Ok(engine) => {
            if let Err(e) = engine.start_watcher() {
                error!("failed to start config watcher: {e}");
            }
            if with_control_server {
                if let Err(e) = start_control_server(&engine, default_control_socket_path()) {
                    error!("failed to start control socket: {e}");
                }
            }
            Box::into_raw(Box::new(KeybayEngineHandle { engine }))
        }
        Err(e) => {
            error!("keybay_engine_new failed: {e}");
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_engine_free(engine: *mut KeybayEngineHandle) {
    if !engine.is_null() {
        unsafe { drop(Box::from_raw(engine)) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_new(
    engine: *mut KeybayEngineHandle,
    session_id: u64,
) -> *mut KeybaySessionHandle {
    if engine.is_null() {
        return ptr::null_mut();
    }
    let eng = unsafe { &*engine }.engine.clone();
    eng.create_session(session_id);
    Box::into_raw(Box::new(KeybaySessionHandle {
        engine: eng,
        session_id,
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_free(session: *mut KeybaySessionHandle) {
    if !session.is_null() {
        let s = unsafe { Box::from_raw(session) };
        s.engine.remove_session(s.session_id);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_key_event(
    session: *mut KeybaySessionHandle,
    ev: *const KeybayKeyEvent,
) -> *mut KeybayRenderSnapshot {
    if session.is_null() || ev.is_null() {
        return ptr::null_mut();
    }
    let sess = unsafe { &*session };
    let kev = unsafe { &*ev };
    let utf8 = if kev.utf8.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(kev.utf8) }
            .to_string_lossy()
            .into_owned()
    };
    let raw = RawKeyEvent {
        keysym: kev.keysym,
        keycode: kev.keycode,
        modifiers: Modifiers {
            shift: kev.shift,
            ctrl: kev.ctrl,
            alt: kev.alt,
            super_key: kev.super_key,
        },
        is_release: kev.is_release,
        is_repeat: kev.is_repeat,
        timestamp_ms: kev.timestamp_ms,
        utf8,
    };

    match sess.engine.handle_key(sess.session_id, &raw) {
        Ok(snap) => snapshot_to_c(snap),
        Err(e) => {
            error!("keybay_session_key_event error: {e}");
            snapshot_to_c(RenderSnapshot {
                consumed: false,
                ..Default::default()
            })
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_select_candidate(
    session: *mut KeybaySessionHandle,
    global_index: u32,
) -> *mut KeybayRenderSnapshot {
    if session.is_null() {
        return ptr::null_mut();
    }
    let sess = unsafe { &*session };
    match sess
        .engine
        .select_candidate(sess.session_id, global_index as usize)
    {
        Ok(snap) => snapshot_to_c(snap),
        Err(e) => {
            error!("keybay_session_select_candidate error: {e}");
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_select_candidate_id(
    session: *mut KeybaySessionHandle,
    cand_id: i32,
) -> *mut KeybayRenderSnapshot {
    if session.is_null() {
        return ptr::null_mut();
    }
    let sess = unsafe { &*session };
    match sess.engine.select_candidate_by_id(sess.session_id, cand_id) {
        Ok(snap) => snapshot_to_c(snap),
        Err(e) => {
            error!("keybay_session_select_candidate_id error: {e}");
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_page(
    session: *mut KeybaySessionHandle,
    prev: bool,
) -> *mut KeybayRenderSnapshot {
    if session.is_null() {
        return ptr::null_mut();
    }
    let sess = unsafe { &*session };
    match sess.engine.page_candidates(sess.session_id, prev) {
        Ok(snap) => snapshot_to_c(snap),
        Err(e) => {
            error!("keybay_session_page error: {e}");
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_reset(
    session: *mut KeybaySessionHandle,
) -> *mut KeybayRenderSnapshot {
    if session.is_null() {
        return ptr::null_mut();
    }
    let sess = unsafe { &*session };
    match sess.engine.reset_session(sess.session_id) {
        Ok(snap) => snapshot_to_c(snap),
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_poll_snapshot(
    session: *mut KeybaySessionHandle,
) -> *mut KeybayRenderSnapshot {
    if session.is_null() {
        return ptr::null_mut();
    }
    let sess = unsafe { &*session };
    match sess.engine.poll_snapshot(sess.session_id) {
        Some(snap) => snapshot_to_c(snap),
        None => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_session_set_surrounding(
    session: *mut KeybaySessionHandle,
    text: *const c_char,
    cursor: u32,
    anchor: u32,
) {
    if session.is_null() || text.is_null() {
        return;
    }
    let sess = unsafe { &*session };
    let text_str = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned();
    sess.engine
        .set_surrounding(sess.session_id, text_str, cursor, anchor);
}

#[unsafe(no_mangle)]
pub extern "C" fn keybay_snapshot_free(snap: *mut KeybayRenderSnapshot) {
    if snap.is_null() {
        return;
    }
    unsafe {
        let boxed = Box::from_raw(snap);
        if !boxed._internal.is_null() {
            let alloc = Box::from_raw(boxed._internal as *mut SnapshotAllocations);
            drop(alloc);
        }
        drop(boxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn ffi_roundtrip_typing_and_cleanup() {
        let temp = std::env::temp_dir().join(format!("keybay-ffi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();
        let cfg_c = CString::new(temp.to_string_lossy().as_ref()).unwrap();

        let engine = keybay_engine_new_with_options(cfg_c.as_ptr(), None, ptr::null_mut(), false);
        assert!(!engine.is_null());
        let session = keybay_session_new(engine, 42);
        assert!(!session.is_null());

        let send = |sym: u32, s: &str| -> *mut KeybayRenderSnapshot {
            let utf8_c = CString::new(s).unwrap();
            let ev = KeybayKeyEvent {
                keysym: sym,
                keycode: 0,
                shift: false,
                ctrl: false,
                alt: false,
                super_key: false,
                is_release: false,
                is_repeat: false,
                timestamp_ms: 100,
                utf8: utf8_c.as_ptr(),
            };
            keybay_session_key_event(session, &ev)
        };

        for (sym, ch) in [
            (0x6e, "n"),
            (0x69, "i"),
            (0x68, "h"),
            (0x6f, "o"),
            (0x6e, "n"),
            (0x67, "g"),
            (0x6f, "o"),
        ] {
            let snap = send(sym, ch);
            assert!(!snap.is_null());
            assert!(unsafe { (*snap).consumed });
            keybay_snapshot_free(snap);
        }

        let space_snap = send(0x20, " ");
        assert!(unsafe { (*space_snap).candidates.present });
        assert!(unsafe { (*space_snap).candidates.item_count } >= 1);
        keybay_snapshot_free(space_snap);

        let enter_snap = send(0xff0d, "");
        let commit_ptr = unsafe { (*enter_snap).commit_text };
        assert!(!commit_ptr.is_null());
        let committed = unsafe { CStr::from_ptr(commit_ptr) }.to_str().unwrap();
        assert_eq!(committed, "日本語");
        keybay_snapshot_free(enter_snap);

        keybay_session_free(session);
        keybay_engine_free(engine);
        let _ = std::fs::remove_dir_all(&temp);
    }
}
