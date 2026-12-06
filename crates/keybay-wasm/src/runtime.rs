use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use keybay_kernel::{
    Candidate, CommittedSegment, ConfigSchema, ConvertOutput, ConvertRequest, ConverterSlot,
    PluginMetadata, PreeditBuffer, PreeditOp, PreeditSlot, Segment, SegmenterSlot, SlotKind,
};
use tracing::{error, warn};
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::bindings::{KeybayHostTrait, converter, host, preedit, segmenter, wit_types};

/// Bridge callbacks implemented by `keybay-host` so Wasm guests can invoke
/// native host services and emit Epoch-tagged async candidates.
pub trait WasmHostBridge: Send + Sync {
    fn log(&self, plugin_id: &str, level: &str, message: &str);
    fn native_call(&self, plugin_id: &str, service: &str, method: &str, payload: &[u8])
        -> Result<Vec<u8>>;
    fn emit_async_candidates(
        &self,
        plugin_id: &str,
        epoch: u64,
        segment_idx: usize,
        candidates: Vec<Candidate>,
        replace: bool,
    ) -> Result<()>;
}

pub struct WasmHostState {
    pub plugin_id: String,
    pub config_json: String,
    pub bridge: Option<Arc<dyn WasmHostBridge>>,
    pub wasi: WasiCtx,
    pub table: ResourceTable,
}

impl WasiView for WasmHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl KeybayHostTrait for WasmHostState {
    fn log(&mut self, level: wit_types::LogLevel, message: String) {
        let lvl = match level {
            wit_types::LogLevel::Trace => "trace",
            wit_types::LogLevel::Debug => "debug",
            wit_types::LogLevel::Info => "info",
            wit_types::LogLevel::Warn => "warn",
            wit_types::LogLevel::Error => "error",
        };
        if let Some(b) = &self.bridge {
            b.log(&self.plugin_id, lvl, &message);
        } else {
            tracing::info!(plugin = %self.plugin_id, level = lvl, "{message}");
        }
    }

    fn get_config_json(&mut self) -> String {
        self.config_json.clone()
    }

    fn native_call(
        &mut self,
        service: String,
        method: String,
        payload: Vec<u8>,
    ) -> std::result::Result<Vec<u8>, String> {
        match &self.bridge {
            Some(b) => b
                .native_call(&self.plugin_id, &service, &method, &payload)
                .map_err(|e| e.to_string()),
            None => Err("native host bridge not configured".to_string()),
        }
    }

    fn emit_async_candidates(
        &mut self,
        epoch: u64,
        segment_idx: u32,
        candidates: Vec<wit_types::Candidate>,
        replace: bool,
    ) -> std::result::Result<(), String> {
        let converted = candidates.into_iter().map(from_wit_candidate).collect();
        match &self.bridge {
            Some(b) => b
                .emit_async_candidates(
                    &self.plugin_id,
                    epoch,
                    segment_idx as usize,
                    converted,
                    replace,
                )
                .map_err(|e| e.to_string()),
            None => Err("async bridge not configured".to_string()),
        }
    }
}

/// Shared Wasmtime engine with Component Model + Epoch timeout ticker.
pub struct WasmEngine {
    engine: Engine,
    linker: Linker<WasmHostState>,
    timeout_ticks: Arc<AtomicU64>,
    ticker_stop: Arc<AtomicBool>,
    ticker_thread: Option<std::thread::JoinHandle<()>>,
}

impl WasmEngine {
    pub fn new(timeout_ms: u64) -> Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);

        let engine = Engine::new(&config)?;
        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        host::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;

        let tick_ms = 5u64;
        let ticks = (timeout_ms.max(5) + tick_ms - 1) / tick_ms;
        let timeout_ticks = Arc::new(AtomicU64::new(ticks.max(1)));
        let ticker_stop = Arc::new(AtomicBool::new(false));
        let engine_clone = engine.clone();
        let stop_clone = ticker_stop.clone();

        let ticker_thread = std::thread::Builder::new()
            .name("keybay-wasm-epoch".into())
            .spawn(move || {
                while !stop_clone.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(tick_ms));
                    engine_clone.increment_epoch();
                }
            })?;

        Ok(Self {
            engine,
            linker,
            timeout_ticks,
            ticker_stop,
            ticker_thread: Some(ticker_thread),
        })
    }

    pub fn set_timeout_ms(&self, timeout_ms: u64) {
        let ticks = ((timeout_ms.max(5) + 4) / 5).max(1);
        self.timeout_ticks.store(ticks, Ordering::Relaxed);
    }

    pub fn load_component_file(
        &self,
        path: &Path,
        config_json: String,
        bridge: Option<Arc<dyn WasmHostBridge>>,
    ) -> Result<Arc<WasmPluginHandle>> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read wasm component: {}", path.display()))?;
        self.load_component_bytes(&bytes, config_json, bridge)
    }

    pub fn load_component_bytes(
        &self,
        bytes: &[u8],
        config_json: String,
        bridge: Option<Arc<dyn WasmHostBridge>>,
    ) -> Result<Arc<WasmPluginHandle>> {
        let component = Component::from_binary(&self.engine, bytes)?;
        let instance_pre = self.linker.instantiate_pre(&component)?;

        let host_state = WasmHostState {
            plugin_id: "pending".to_string(),
            config_json,
            bridge,
            wasi: WasiCtxBuilder::new().build(),
            table: ResourceTable::new(),
        };
        let mut store = Store::new(&self.engine, host_state);
        store.set_epoch_deadline(self.timeout_ticks.load(Ordering::Relaxed));

        let instance = instance_pre.instantiate(&mut store)?;

        // Probe supported slot interfaces by attempting to bind each interface on the
        // single resident component instance.
        let mut has_preedit = false;
        let mut has_segmenter = false;
        let mut has_converter = false;

        let preedit_bindings = preedit::PreeditPluginIndices::new(&instance_pre)
            .ok()
            .and_then(|idx| idx.load(&mut store, &instance).ok());
        if preedit_bindings.is_some() {
            has_preedit = true;
        }

        let segmenter_bindings = segmenter::SegmenterPluginIndices::new(&instance_pre)
            .ok()
            .and_then(|idx| idx.load(&mut store, &instance).ok());
        if segmenter_bindings.is_some() {
            has_segmenter = true;
        }

        let converter_bindings = converter::ConverterPluginIndices::new(&instance_pre)
            .ok()
            .and_then(|idx| idx.load(&mut store, &instance).ok());
        if converter_bindings.is_some() {
            has_converter = true;
        }

        let manifest = if let Some(b) = &preedit_bindings {
            b.keybay_ime_lifecycle().call_manifest(&mut store)?
        } else if let Some(b) = &segmenter_bindings {
            b.keybay_ime_lifecycle().call_manifest(&mut store)?
        } else if let Some(b) = &converter_bindings {
            b.keybay_ime_lifecycle().call_manifest(&mut store)?
        } else {
            bail!("wasm component does not export any supported keybay slot world");
        };

        store.data_mut().plugin_id = manifest.id.clone();

        let schema: ConfigSchema = serde_json::from_str(&manifest.config_schema_json)
            .unwrap_or_else(|_| ConfigSchema {
                plugin_id: manifest.id.clone(),
                display_name: manifest.name.clone(),
                ..Default::default()
            });

        let mut provides = Vec::new();
        if has_preedit {
            provides.push(SlotKind::Preedit);
        }
        if has_segmenter {
            provides.push(SlotKind::Segmenter);
        }
        if has_converter {
            provides.push(SlotKind::Converter);
        }

        let metadata = PluginMetadata {
            id: manifest.id,
            name: manifest.name,
            version: manifest.version,
            provides,
            hooks: Vec::new(),
            default_priority: keybay_kernel::DEFAULT_MIDDLEWARE_PRIORITY,
            module_slug: None,
            config_schema: schema,
        };

        Ok(Arc::new(WasmPluginHandle {
            metadata,
            timeout_ticks: self.timeout_ticks.clone(),
            faulted: AtomicBool::new(false),
            inner: Mutex::new(ResidentWasm {
                store,
                preedit: preedit_bindings,
                segmenter: segmenter_bindings,
                converter: converter_bindings,
            }),
        }))
    }
}

impl Drop for WasmEngine {
    fn drop(&mut self) {
        self.ticker_stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.ticker_thread.take() {
            let _ = handle.join();
        }
    }
}

struct ResidentWasm {
    store: Store<WasmHostState>,
    preedit: Option<preedit::PreeditPlugin>,
    segmenter: Option<segmenter::SegmenterPlugin>,
    converter: Option<converter::ConverterPlugin>,
}

/// A resident, crash-isolated Wasm plugin instance that can back one or more slots.
pub struct WasmPluginHandle {
    pub metadata: PluginMetadata,
    timeout_ticks: Arc<AtomicU64>,
    faulted: AtomicBool,
    inner: Mutex<ResidentWasm>,
}

impl WasmPluginHandle {
    pub fn is_faulted(&self) -> bool {
        self.faulted.load(Ordering::Relaxed)
    }

    pub fn update_config_json(&self, config_json: String) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.store.data_mut().config_json = config_json;
        }
    }

    fn prepare_deadline(&self, store: &mut Store<WasmHostState>) {
        store.set_epoch_deadline(self.timeout_ticks.load(Ordering::Relaxed));
    }

    fn mark_faulted(&self, err: &anyhow::Error) {
        self.faulted.store(true, Ordering::Relaxed);
        error!(plugin = %self.metadata.id, error = %err, "wasm plugin trapped or timed out; isolating fault");
    }

    pub fn slot_adapter(self: &Arc<Self>) -> WasmSlotAdapter {
        WasmSlotAdapter {
            handle: self.clone(),
        }
    }
}

/// Adapts a resident `WasmPluginHandle` to Keybay's `PreeditSlot`, `SegmenterSlot`,
/// and `ConverterSlot` traits with automatic trap/timeout isolation.
#[derive(Clone)]
pub struct WasmSlotAdapter {
    pub handle: Arc<WasmPluginHandle>,
}

impl WasmSlotAdapter {
    fn plugin_id(&self) -> &str {
        &self.handle.metadata.id
    }
}

impl PreeditSlot for WasmSlotAdapter {
    fn id(&self) -> &str {
        self.plugin_id()
    }

    fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer> {
        if self.handle.is_faulted() {
            bail!("wasm plugin '{}' is faulted", self.plugin_id());
        }
        let mut guard = self
            .handle
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("wasm store lock poisoned"))?;
        let ResidentWasm { store, preedit, .. } = &mut *guard;
        let plugin = preedit.as_ref().ok_or_else(|| {
            anyhow::anyhow!("wasm plugin '{}' does not export preedit", self.plugin_id())
        })?;
        self.handle.prepare_deadline(store);

        let wit_state = wit_types::PreeditBuffer {
            raw: state.raw.clone(),
            text: state.text.clone(),
            cursor_char: state.cursor_char as u32,
        };
        let wit_op = match op {
            PreeditOp::InsertChar(s) => wit_types::PreeditOp::InsertChar(s),
            PreeditOp::Backspace => wit_types::PreeditOp::Backspace,
            PreeditOp::Delete => wit_types::PreeditOp::Delete,
            PreeditOp::MoveCursor(d) => wit_types::PreeditOp::MoveCursor(d),
            PreeditOp::CommitRaw => wit_types::PreeditOp::CommitRaw,
            PreeditOp::Clear => wit_types::PreeditOp::Clear,
        };

        match plugin
            .keybay_ime_preedit()
            .call_apply_edit(store, &wit_state, &wit_op)
        {
            Ok(Ok(res)) => Ok(PreeditBuffer {
                raw: res.raw,
                text: res.text,
                cursor_char: res.cursor_char as usize,
            }),
            Ok(Err(msg)) => {
                warn!(plugin = %self.plugin_id(), "wasm preedit error: {msg}");
                bail!("{msg}")
            }
            Err(err) => {
                let err: anyhow::Error = err.into();
                self.handle.mark_faulted(&err);
                Err(err)
            }
        }
    }
}

impl SegmenterSlot for WasmSlotAdapter {
    fn id(&self) -> &str {
        self.plugin_id()
    }

    fn segment(
        &self,
        text: &str,
        cursor_byte: usize,
        locked_splits: &[usize],
    ) -> Result<Vec<Segment>> {
        if self.handle.is_faulted() {
            bail!("wasm plugin '{}' is faulted", self.plugin_id());
        }
        let mut guard = self
            .handle
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("wasm store lock poisoned"))?;
        let ResidentWasm {
            store, segmenter, ..
        } = &mut *guard;
        let plugin = segmenter.as_ref().ok_or_else(|| {
            anyhow::anyhow!("wasm plugin '{}' does not export segmenter", self.plugin_id())
        })?;
        self.handle.prepare_deadline(store);

        let splits: Vec<u32> = locked_splits.iter().map(|&b| b as u32).collect();
        match plugin
            .keybay_ime_segmenter()
            .call_split(store, text, cursor_byte as u32, &splits)
        {
            Ok(Ok(segs)) => Ok(segs
                .into_iter()
                .map(|s| Segment {
                    reading: s.reading,
                    start_byte: s.start_byte as usize,
                    end_byte: s.end_byte as usize,
                    locked: s.locked,
                })
                .collect()),
            Ok(Err(msg)) => bail!("{msg}"),
            Err(err) => {
                let err: anyhow::Error = err.into();
                self.handle.mark_faulted(&err);
                Err(err)
            }
        }
    }
}

impl ConverterSlot for WasmSlotAdapter {
    fn id(&self) -> &str {
        self.plugin_id()
    }

    fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput> {
        if self.handle.is_faulted() {
            bail!("wasm plugin '{}' is faulted", self.plugin_id());
        }
        let mut guard = self
            .handle
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("wasm store lock poisoned"))?;
        let ResidentWasm {
            store, converter, ..
        } = &mut *guard;
        let plugin = converter.as_ref().ok_or_else(|| {
            anyhow::anyhow!("wasm plugin '{}' does not export converter", self.plugin_id())
        })?;
        self.handle.prepare_deadline(store);

        let wit_req = wit_types::ConvertRequest {
            segments: req
                .segments
                .iter()
                .map(|s| wit_types::Segment {
                    reading: s.reading.clone(),
                    start_byte: s.start_byte as u32,
                    end_byte: s.end_byte as u32,
                    locked: s.locked,
                })
                .collect(),
            active_segment: req.active_segment as u32,
            surrounding_text: req.surrounding_text.clone(),
            surrounding_cursor: req.surrounding_cursor,
            epoch: req.epoch,
            is_suggest: req.is_suggest,
        };

        match plugin.keybay_ime_converter().call_convert(store, &wit_req) {
            Ok(Ok(out)) => Ok(ConvertOutput {
                segment_candidates: out
                    .segment_candidates
                    .into_iter()
                    .map(|sc| sc.candidates.into_iter().map(from_wit_candidate).collect())
                    .collect(),
                async_pending: out.async_pending,
                ..Default::default()
            }),
            Ok(Err(msg)) => bail!("{msg}"),
            Err(err) => {
                let err: anyhow::Error = err.into();
                self.handle.mark_faulted(&err);
                Err(err)
            }
        }
    }

    fn on_commit(&self, committed: &[CommittedSegment]) -> Result<()> {
        if self.handle.is_faulted() {
            bail!("wasm plugin '{}' is faulted", self.plugin_id());
        }
        let mut guard = self
            .handle
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("wasm store lock poisoned"))?;
        let ResidentWasm {
            store, converter, ..
        } = &mut *guard;
        let plugin = converter.as_ref().ok_or_else(|| {
            anyhow::anyhow!("wasm plugin '{}' does not export converter", self.plugin_id())
        })?;
        self.handle.prepare_deadline(store);

        let wit_committed: Vec<wit_types::CommittedSegment> = committed
            .iter()
            .map(|c| wit_types::CommittedSegment {
                reading: c.reading.clone(),
                surface: c.surface.clone(),
            })
            .collect();

        match plugin
            .keybay_ime_converter()
            .call_on_commit(store, &wit_committed)
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(msg)) => bail!("{msg}"),
            Err(err) => {
                let err: anyhow::Error = err.into();
                self.handle.mark_faulted(&err);
                Err(err)
            }
        }
    }
}

fn from_wit_candidate(c: wit_types::Candidate) -> Candidate {
    Candidate {
        text: c.text,
        reading: c.reading,
        comment: c.comment,
        meaning: None,
        source: c.source,
        score: c.score,
        id: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use wit_component::{ComponentEncoder, StringEncoding};
    use wit_parser::Resolve;

    fn build_test_segmenter_component(trap_on_split: bool) -> Vec<u8> {
        let split_body = if trap_on_split {
            "unreachable"
        } else {
            // Return ok(list<segment>) with 1 segment pointing to input (ptr, len):
            // Layout at retptr (addr 2048):
            //   [0]: discriminant 0 (Ok)
            //   [4]: list ptr = 3072
            //   [8]: list len = 1
            // Segment struct at 3072 (16 bytes: ptr, len, start_byte, end_byte, locked):
            //   actually 20 bytes: [reading_ptr:i32, reading_len:i32, start:i32, end:i32, locked:i32]
            r#"
            ;; Bump global call counter at addr 1024 to verify resident memory
            (i32.store (i32.const 1024) (i32.add (i32.load (i32.const 1024)) (i32.const 1)))
            ;; Segment record at 3072
            (i32.store (i32.const 3072) (local.get 0))
            (i32.store (i32.const 3076) (local.get 1))
            (i32.store (i32.const 3080) (i32.const 0))
            (i32.store (i32.const 3084) (local.get 1))
            (i32.store (i32.const 3088) (i32.const 0))
            ;; result<list<segment>, string> at 2048
            (i32.store (i32.const 2048) (i32.const 0))
            (i32.store (i32.const 2052) (i32.const 3072))
            (i32.store (i32.const 2056) (i32.const 1))
            (i32.const 2048)
            "#
        };

        // Plugin manifest record in linear memory:
        // id="wasm.seg" (8 bytes @ 4096), name="WasmSeg" (7 bytes @ 4112),
        // version="0.1.0" (5 bytes @ 4128), provides=[segmenter(2)] (@ 4144, len 1),
        // config-schema-json="{}" (2 bytes @ 4160).
        // Manifest struct at 4200: 9 * 4 = 36 bytes.
        let wat_src = format!(
            r#"
            (module
              (import "keybay:ime/host@0.1.0" "log" (func $host_log (param i32 i32 i32)))
              (import "keybay:ime/host@0.1.0" "get-config-json" (func $host_cfg (param i32)))
              (import "keybay:ime/host@0.1.0" "native-call" (func $host_native (param i32 i32 i32 i32 i32 i32 i32)))
              (import "keybay:ime/host@0.1.0" "emit-async-candidates" (func $host_async (param i64 i32 i32 i32 i32 i32)))

              (memory (export "memory") 1)
              (global $bump (mut i32) (i32.const 8192))

              (data (i32.const 4096) "wasm.seg")
              (data (i32.const 4112) "WasmSeg")
              (data (i32.const 4128) "0.1.0")
              (data (i32.const 4144) "\02") ;; slot-kind::segmenter = 2
              (data (i32.const 4160) "{{}}")

              (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (local.get $ptr) (local.get 3)))
                (local.get $ptr)
              )

              (func (export "keybay:ime/lifecycle@0.1.0#manifest") (result i32)
                (i32.store (i32.const 4200) (i32.const 4096))
                (i32.store (i32.const 4204) (i32.const 8))
                (i32.store (i32.const 4208) (i32.const 4112))
                (i32.store (i32.const 4212) (i32.const 7))
                (i32.store (i32.const 4216) (i32.const 4128))
                (i32.store (i32.const 4220) (i32.const 5))
                (i32.store (i32.const 4224) (i32.const 4144))
                (i32.store (i32.const 4228) (i32.const 1))
                (i32.store (i32.const 4232) (i32.const 4160))
                (i32.store (i32.const 4236) (i32.const 2))
                (i32.const 4200)
              )

              (func (export "keybay:ime/segmenter@0.1.0#split")
                (param i32 i32 i32 i32 i32) (result i32)
                {split_body}
              )
            )
            "#
        );

        let mut core_wasm = wat::parse_str(&wat_src).expect("valid wat");
        let mut resolve = Resolve::new();
        let wit_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../wit");
        let (pkg_id, _) = resolve.push_dir(&wit_dir).expect("parse wit dir");
        let world_id = resolve
            .select_world(&[pkg_id], Some("segmenter-plugin"))
            .expect("select segmenter-plugin world");
        wit_component::embed_component_metadata(
            &mut core_wasm,
            &resolve,
            world_id,
            StringEncoding::UTF8,
            false,
        )
        .expect("embed metadata");

        ComponentEncoder::default()
            .module(&core_wasm)
            .expect("set module")
            .validate(true)
            .encode()
            .expect("encode component")
    }

    #[test]
    fn loads_resident_wasm_component_and_isolates_traps() {
        let wasm_engine = WasmEngine::new(50).unwrap();

        // 1. Valid resident segmenter component
        let comp = build_test_segmenter_component(false);
        let handle = wasm_engine
            .load_component_bytes(&comp, "{}".into(), None)
            .unwrap();
        assert_eq!(handle.metadata.id, "wasm.seg");
        assert!(handle.metadata.provides.contains(&SlotKind::Segmenter));
        let adapter = handle.slot_adapter();
        let segs = adapter.segment("にほんご", 0, &[]).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].reading, "にほんご");

        // 2. Trapping component marks faulted without crashing host
        let bad_comp = build_test_segmenter_component(true);
        let bad_handle = wasm_engine
            .load_component_bytes(&bad_comp, "{}".into(), None)
            .unwrap();
        let bad_adapter = bad_handle.slot_adapter();
        let err = bad_adapter.segment("テスト", 0, &[]);
        assert!(err.is_err());
        assert!(bad_handle.is_faulted());
    }
}
