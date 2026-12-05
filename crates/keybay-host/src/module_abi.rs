use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use keybay_kernel::{
    CommittedSegment, ConvertOutput, ConvertRequest, ConverterSlot, Intent, PluginMetadata,
    PreeditBuffer, PreeditOp, PreeditSlot, Segment, SegmenterSlot, SessionIntentContext,
    SessionIntentOutcome, SessionState, SlotKind,
};
use serde::{Deserialize, Serialize};

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type ManifestJsonFn = unsafe extern "C" fn(out_ptr: *mut *mut c_char, out_len: *mut usize) -> bool;
type CreateFn = unsafe extern "C" fn(
    config_json: *const c_char,
    config_len: usize,
    err_ptr: *mut *mut c_char,
    err_len: *mut usize,
) -> *mut c_void;
type CallFn = unsafe extern "C" fn(
    handle: *mut c_void,
    slot_id: *const c_char,
    op: *const c_char,
    input_json: *const c_char,
    input_len: usize,
    out_ptr: *mut *mut c_char,
    out_len: *mut usize,
    err_ptr: *mut *mut c_char,
    err_len: *mut usize,
) -> c_int;
type DestroyFn = unsafe extern "C" fn(handle: *mut c_void);
type FreeStrFn = unsafe extern "C" fn(ptr: *mut c_char, len: usize);

#[derive(Debug, Clone, Deserialize)]
pub struct NativeModuleManifest {
    pub plugins: Vec<PluginMetadata>,
}

/// Loaded native `.so` dynamic library implementing `keybay_module_v1` C ABI.
pub struct NativeModuleLibrary {
    lib_handle: *mut c_void,
    create_fn: CreateFn,
    call_fn: CallFn,
    destroy_fn: DestroyFn,
    free_str_fn: FreeStrFn,
    pub manifest: NativeModuleManifest,
}

unsafe impl Send for NativeModuleLibrary {}
unsafe impl Sync for NativeModuleLibrary {}

impl NativeModuleLibrary {
    pub fn load(path: &Path) -> Result<Arc<Self>> {
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .with_context(|| format!("invalid library path: {}", path.display()))?;

        unsafe {
            let _ = libc::dlerror();
            let lib_handle = libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if lib_handle.is_null() {
                let err = take_dlerror();
                bail!("dlopen({}) failed: {err}", path.display());
            }

            let res = (|| -> Result<Self> {
                let abi_fn: AbiVersionFn = std::mem::transmute(load_sym(
                    lib_handle,
                    b"keybay_module_abi_version\0",
                )?);
                let abi_ver = abi_fn();
                if abi_ver != 1 {
                    bail!(
                        "unsupported module ABI version {abi_ver} in {} (expected 1)",
                        path.display()
                    );
                }

                let manifest_fn: ManifestJsonFn = std::mem::transmute(load_sym(
                    lib_handle,
                    b"keybay_module_manifest_json\0",
                )?);
                let create_fn: CreateFn =
                    std::mem::transmute(load_sym(lib_handle, b"keybay_module_create\0")?);
                let call_fn: CallFn =
                    std::mem::transmute(load_sym(lib_handle, b"keybay_module_call\0")?);
                let destroy_fn: DestroyFn =
                    std::mem::transmute(load_sym(lib_handle, b"keybay_module_destroy\0")?);
                let free_str_fn: FreeStrFn =
                    std::mem::transmute(load_sym(lib_handle, b"keybay_module_free_str\0")?);

                let mut out_ptr: *mut c_char = ptr::null_mut();
                let mut out_len: usize = 0;
                if !manifest_fn(&mut out_ptr, &mut out_len) || out_ptr.is_null() {
                    bail!("keybay_module_manifest_json failed in {}", path.display());
                }
                let raw_json = take_c_string(out_ptr, out_len, free_str_fn)?;
                let manifest: NativeModuleManifest = serde_json::from_str(&raw_json)
                    .with_context(|| format!("invalid manifest JSON in {}", path.display()))?;

                Ok(Self {
                    lib_handle,
                    create_fn,
                    call_fn,
                    destroy_fn,
                    free_str_fn,
                    manifest,
                })
            })();

            match res {
                Ok(m) => Ok(Arc::new(m)),
                Err(e) => {
                    libc::dlclose(lib_handle);
                    Err(e)
                }
            }
        }
    }

    pub fn instantiate(self: &Arc<Self>, config_json: &str) -> Result<Arc<NativeModuleInstance>> {
        let mut err_ptr: *mut c_char = ptr::null_mut();
        let mut err_len: usize = 0;
        let handle = unsafe {
            (self.create_fn)(
                config_json.as_ptr() as *const c_char,
                config_json.len(),
                &mut err_ptr,
                &mut err_len,
            )
        };
        if handle.is_null() {
            let err_msg = if !err_ptr.is_null() {
                unsafe { take_c_string(err_ptr, err_len, self.free_str_fn) }
                    .unwrap_or_else(|_| "unknown create error".into())
            } else {
                "keybay_module_create returned null".into()
            };
            bail!("{err_msg}");
        }
        Ok(Arc::new(NativeModuleInstance {
            lib: self.clone(),
            handle,
        }))
    }
}

impl Drop for NativeModuleLibrary {
    fn drop(&mut self) {
        if !self.lib_handle.is_null() {
            unsafe {
                libc::dlclose(self.lib_handle);
            }
        }
    }
}

pub struct NativeModuleInstance {
    lib: Arc<NativeModuleLibrary>,
    handle: *mut c_void,
}

unsafe impl Send for NativeModuleInstance {}
unsafe impl Sync for NativeModuleInstance {}

impl NativeModuleInstance {
    pub fn call(&self, slot_id: &str, op: &str, input_json: &str) -> Result<String> {
        let c_slot = CString::new(slot_id)?;
        let c_op = CString::new(op)?;
        let mut out_ptr: *mut c_char = ptr::null_mut();
        let mut out_len: usize = 0;
        let mut err_ptr: *mut c_char = ptr::null_mut();
        let mut err_len: usize = 0;

        let rc = unsafe {
            (self.lib.call_fn)(
                self.handle,
                c_slot.as_ptr(),
                c_op.as_ptr(),
                input_json.as_ptr() as *const c_char,
                input_json.len(),
                &mut out_ptr,
                &mut out_len,
                &mut err_ptr,
                &mut err_len,
            )
        };

        if rc != 0 {
            let err_msg = if !err_ptr.is_null() {
                unsafe { take_c_string(err_ptr, err_len, self.lib.free_str_fn) }
                    .unwrap_or_else(|_| format!("native module error rc={rc}"))
            } else {
                format!("native module call {slot_id}::{op} failed with rc={rc}")
            };
            bail!("{err_msg}");
        }

        if out_ptr.is_null() {
            return Ok("null".to_string());
        }
        unsafe { take_c_string(out_ptr, out_len, self.lib.free_str_fn) }
    }
}

impl Drop for NativeModuleInstance {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.lib.destroy_fn)(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

pub struct DynamicPreeditSlot {
    pub id: String,
    pub instance: Arc<NativeModuleInstance>,
}

impl PreeditSlot for DynamicPreeditSlot {
    fn id(&self) -> &str {
        &self.id
    }

    fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer> {
        #[derive(Serialize)]
        struct Req<'a> {
            state: &'a PreeditBuffer,
            op: PreeditOp,
        }
        let raw = self.instance.call(
            &self.id,
            "apply_edit",
            &serde_json::to_string(&Req { state, op })?,
        )?;
        Ok(serde_json::from_str(&raw)?)
    }
}

pub struct DynamicSegmenterSlot {
    pub id: String,
    pub instance: Arc<NativeModuleInstance>,
}

impl SegmenterSlot for DynamicSegmenterSlot {
    fn id(&self) -> &str {
        &self.id
    }

    fn segment(
        &self,
        text: &str,
        cursor_byte: usize,
        locked_splits: &[usize],
    ) -> Result<Vec<Segment>> {
        #[derive(Serialize)]
        struct Req<'a> {
            text: &'a str,
            cursor_byte: usize,
            locked_splits: &'a [usize],
        }
        let raw = self.instance.call(
            &self.id,
            "segment",
            &serde_json::to_string(&Req {
                text,
                cursor_byte,
                locked_splits,
            })?,
        )?;
        Ok(serde_json::from_str(&raw)?)
    }
}

pub struct DynamicConverterSlot {
    pub id: String,
    pub instance: Arc<NativeModuleInstance>,
}

impl ConverterSlot for DynamicConverterSlot {
    fn id(&self) -> &str {
        &self.id
    }

    fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput> {
        let raw = self
            .instance
            .call(&self.id, "convert", &serde_json::to_string(req)?)?;
        Ok(serde_json::from_str(&raw)?)
    }

    fn on_commit(&self, committed: &[CommittedSegment]) -> Result<()> {
        let _ = self.instance.call(
            &self.id,
            "on_commit",
            &serde_json::to_string(committed)?,
        )?;
        Ok(())
    }

    fn handle_session_intent(
        &self,
        session_id: u64,
        state: &mut SessionState,
        intent: &Intent,
        ctx: &SessionIntentContext<'_>,
    ) -> Result<Option<SessionIntentOutcome>> {
        #[derive(Serialize)]
        struct ContextWire<'a> {
            preedit_id: &'a str,
            segmenter_id: &'a str,
        }
        #[derive(Serialize)]
        struct Req<'a> {
            session_id: u64,
            state: &'a SessionState,
            intent: &'a Intent,
            context: ContextWire<'a>,
        }
        #[derive(Deserialize)]
        struct Resp {
            outcome: Option<SessionIntentOutcome>,
            state: Option<SessionState>,
        }

        let payload = serde_json::to_string(&Req {
            session_id,
            state,
            intent,
            context: ContextWire {
                preedit_id: ctx.preedit_id,
                segmenter_id: ctx.segmenter_id,
            },
        })?;
        let raw = self
            .instance
            .call(&self.id, "handle_session_intent", &payload)?;
        let resp: Resp = serde_json::from_str(&raw)?;
        if resp.outcome.is_some()
            && let Some(next_state) = resp.state
        {
            *state = next_state;
        }
        Ok(resp.outcome)
    }

    fn reset_session(&self, session_id: u64) -> Result<()> {
        let _ = self.instance.call(
            &self.id,
            "reset_session",
            &serde_json::json!({ "session_id": session_id }).to_string(),
        )?;
        Ok(())
    }

    fn close_session(&self, session_id: u64) {
        let _ = self.instance.call(
            &self.id,
            "close_session",
            &serde_json::json!({ "session_id": session_id }).to_string(),
        );
    }
}

pub fn plugin_provides(meta: &PluginMetadata, kind: SlotKind) -> bool {
    meta.provides.is_empty() || meta.provides.contains(&kind)
}

unsafe fn load_sym(lib: *mut c_void, name: &[u8]) -> Result<*mut c_void> {
    let _ = unsafe { libc::dlerror() };
    let sym = unsafe { libc::dlsym(lib, name.as_ptr() as *const c_char) };
    if sym.is_null() {
        let name_str = String::from_utf8_lossy(&name[..name.len().saturating_sub(1)]);
        bail!("missing symbol '{name_str}': {}", unsafe { take_dlerror() });
    }
    Ok(sym)
}

unsafe fn take_dlerror() -> String {
    let p = unsafe { libc::dlerror() };
    if p.is_null() {
        "unknown dynamic linker error".into()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

unsafe fn take_c_string(ptr: *mut c_char, len: usize, free_fn: FreeStrFn) -> Result<String> {
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    let s = std::str::from_utf8(bytes)
        .context("native module returned invalid UTF-8")?
        .to_string();
    unsafe { free_fn(ptr, len) };
    Ok(s)
}
