mod catalog;
mod services;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use keybay_js::{JsEngine, JsHostBridge, JsPluginHandle};
use keybay_kernel::{
    ActiveSlots, Candidate, ConfigSchema, EffectRegistry, InputMode, Intent, Kernel, KeybayConfig,
    MiddlewaresConfig, PluginMetadata, RawKeyEvent, RenderSnapshot, SessionPhase, SessionState,
    SlotKind, SlotsConfig,
};
use keybay_wasm::{WasmEngine, WasmHostBridge, WasmPluginHandle};
use notify::{EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};

use crate::fallback::{
    SafeConverterSlot, SafeKeymapSlot, SafeLayoutSlot, SafePreeditSlot, SafeSegmenterSlot,
};
use crate::importer::{
    ImportedModuleRecord, default_modules_dir, discover_modules, import_module as do_import_module,
    remove_module as do_remove_module,
};
use crate::log::SessionLogger;
use crate::module_abi::{NativeModuleInstance, NativeModuleLibrary};
use crate::native::NativeServiceRegistry;

use catalog::{LoadedPlugin, NativeBindingSpec};
use services::HostBridgeImpl;

pub type WakeupCallback = Arc<dyn Fn(u64) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatus {
    pub generation: u64,
    pub active_slots: HashMap<String, String>,
    #[serde(default)]
    pub active_middlewares: MiddlewaresConfig,
    pub faulted_slots: Vec<String>,
    pub native_services: Vec<String>,
    pub last_reload_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginCatalog {
    pub plugins: Vec<PluginMetadata>,
    pub active_slots: SlotsConfig,
    #[serde(default)]
    pub active_middlewares: MiddlewaresConfig,
    pub status: EngineStatus,
}

pub(super) struct LoadedGeneration {
    pub(super) id: u64,
    pub(super) config: KeybayConfig,
    pub(super) slots: ActiveSlots,
    pub(super) schemas: Vec<ConfigSchema>,
    pub(super) wasm_plugins: HashMap<String, Arc<WasmPluginHandle>>,
    pub(super) native_services: HashMap<String, Arc<NativeModuleInstance>>,
    pub(super) effects: EffectRegistry,
}

pub struct KeybayEngine {
    pub(super) config_dir: PathBuf,
    pub(super) modules_dir: PathBuf,
    pub(super) js_engine: Arc<JsEngine>,
    pub(super) wasm_engine: Arc<WasmEngine>,
    pub(super) native_registry: Arc<NativeServiceRegistry>,
    pub(super) native_libs: Mutex<HashMap<PathBuf, Arc<NativeModuleLibrary>>>,
    pub(super) generation: RwLock<Option<Arc<LoadedGeneration>>>,
    next_gen_id: AtomicU64,
    sessions: RwLock<HashMap<u64, Arc<Mutex<SessionState>>>>,
    pending_snapshots: Mutex<HashMap<u64, RenderSnapshot>>,
    wakeup_cb: RwLock<Option<WakeupCallback>>,
    logger: Arc<SessionLogger>,
    last_reload_error: RwLock<Option<String>>,
    tokio_rt: tokio::runtime::Runtime,
    watcher_stop: Arc<AtomicBool>,
    watcher_handle: Mutex<Option<notify::RecommendedWatcher>>,
}

impl KeybayEngine {
    pub fn new(config_dir: PathBuf, wakeup_cb: Option<WakeupCallback>) -> Result<Arc<Self>> {
        Self::new_with_modules_dir(config_dir, default_modules_dir(), wakeup_cb)
    }

    pub fn new_with_modules_dir(
        config_dir: PathBuf,
        modules_dir: PathBuf,
        wakeup_cb: Option<WakeupCallback>,
    ) -> Result<Arc<Self>> {
        let data_dir = dirs_log_path();
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;

        let native_registry = Arc::new(NativeServiceRegistry::new());
        let wasm_engine = Arc::new(WasmEngine::new(50)?);
        let logger = Arc::new(SessionLogger::new(data_dir, false));

        let engine = Arc::new_cyclic(|weak| {
            let bridge: Arc<dyn JsHostBridge> = Arc::new(HostBridgeImpl {
                engine: weak.clone(),
            });
            let js_engine =
                JsEngine::new(Some(bridge), 50).expect("failed to start QuickJS engine");
            catalog::register_shared_modules(&js_engine)
                .expect("failed to register shared QuickJS modules");
            Self {
                config_dir: config_dir.clone(),
                modules_dir: modules_dir.clone(),
                js_engine: Arc::new(js_engine),
                wasm_engine: wasm_engine.clone(),
                native_registry: native_registry.clone(),
                native_libs: Mutex::new(HashMap::new()),
                generation: RwLock::new(None),
                next_gen_id: AtomicU64::new(1),
                sessions: RwLock::new(HashMap::new()),
                pending_snapshots: Mutex::new(HashMap::new()),
                wakeup_cb: RwLock::new(wakeup_cb),
                logger,
                last_reload_error: RwLock::new(None),
                tokio_rt,
                watcher_stop: Arc::new(AtomicBool::new(false)),
                watcher_handle: Mutex::new(None),
            }
        });

        if let Err(err) = engine.reload_from_disk() {
            warn!("initial config failed to mount ({err}); falling back to builtin defaults");
            engine.load_config(KeybayConfig::default())?;
            *engine
                .last_reload_error
                .write()
                .expect("error lock poisoned") = Some(err.to_string());
        }
        Ok(engine)
    }

    pub fn modules_dir(&self) -> &PathBuf {
        &self.modules_dir
    }

    pub fn set_wakeup_callback(&self, cb: WakeupCallback) {
        *self.wakeup_cb.write().expect("wakeup lock poisoned") = Some(cb);
    }

    pub fn native_registry(&self) -> &Arc<NativeServiceRegistry> {
        &self.native_registry
    }

    pub fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.tokio_rt.handle().clone()
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn import_module(
        self: &Arc<Self>,
        source: &str,
        name_override: Option<&str>,
    ) -> Result<ImportedModuleRecord> {
        let rec = do_import_module(&self.modules_dir, source, name_override)?;
        if let Some(ref lib_path) = rec.native_library_path {
            self.native_libs.lock().expect("native libs lock").remove(lib_path);
        }
        let _ = self.reload_from_disk();
        Ok(rec)
    }

    pub fn remove_module(self: &Arc<Self>, slug: &str) -> Result<()> {
        do_remove_module(&self.modules_dir, slug)?;
        self.native_libs.lock().expect("native libs lock").clear();
        let _ = self.reload_from_disk();
        Ok(())
    }

    pub fn list_imported_modules(&self) -> Vec<ImportedModuleRecord> {
        discover_modules(&self.collect_module_roots())
            .into_iter()
            .map(|m| m.record)
            .collect()
    }

    pub fn reload_from_disk(self: &Arc<Self>) -> Result<()> {
        let cfg_path = self.config_path();
        let config = if cfg_path.exists() {
            let raw = std::fs::read_to_string(&cfg_path)
                .with_context(|| format!("failed to read {}", cfg_path.display()))?;
            KeybayConfig::parse_toml(&raw)?
        } else {
            KeybayConfig::default()
        };

        match self.load_config(config) {
            Ok(()) => {
                *self
                    .last_reload_error
                    .write()
                    .expect("error lock poisoned") = None;
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                error!("hot-reload failed (keeping previous healthy generation): {msg}");
                *self
                    .last_reload_error
                    .write()
                    .expect("error lock poisoned") = Some(msg);
                Err(err)
            }
        }
    }

    pub fn load_config(self: &Arc<Self>, config: KeybayConfig) -> Result<()> {
        self.wasm_engine
            .set_timeout_ms(config.runtime.wasm_timeout_ms);
        self.logger.set_enabled(config.runtime.log_session_jsonl);

        let gen_id = self.next_gen_id.fetch_add(1, Ordering::Relaxed);
        let effects = EffectRegistry::new();
        let mut schemas = Vec::new();
        let mut loaded_js: HashMap<String, Arc<JsPluginHandle>> = HashMap::new();
        let mut loaded_wasm: HashMap<String, Arc<WasmPluginHandle>> = HashMap::new();
        let mut loaded_native: HashMap<String, NativeBindingSpec> = HashMap::new();
        let mut native_instances: HashMap<PathBuf, Arc<NativeModuleInstance>> = HashMap::new();
        let mut native_services: HashMap<String, Arc<NativeModuleInstance>> = HashMap::new();

        let search_dirs = self.collect_plugin_dirs(&config);
        let native_index = self.index_external_native_plugins(&search_dirs);
        let bridge: Arc<dyn WasmHostBridge> = Arc::new(HostBridgeImpl {
            engine: Arc::downgrade(self),
        });

        let requested = [
            (SlotKind::Keymap, config.slots.keymap.clone()),
            (SlotKind::Preedit, config.slots.preedit.clone()),
            (SlotKind::Segmenter, config.slots.segmenter.clone()),
            (SlotKind::Converter, config.slots.converter.clone()),
            (SlotKind::Layout, config.slots.layout.clone()),
        ];

        for (_slot, spec) in &requested {
            if loaded_js.contains_key(spec)
                || loaded_wasm.contains_key(spec)
                || loaded_native.contains_key(spec)
            {
                continue;
            }
            if let Some(entry) = native_index.get(spec) {
                let instance = self.get_or_instantiate_native(
                    &entry.lib_path,
                    &entry.lib,
                    &config,
                    &mut native_instances,
                    &mut native_services,
                    &mut schemas,
                    &effects,
                )?;
                loaded_native.insert(
                    spec.clone(),
                    NativeBindingSpec {
                        instance,
                        metadata: entry.metadata.clone(),
                    },
                );
                continue;
            }

            match self.resolve_and_load_plugin(
                spec,
                gen_id,
                &config,
                &search_dirs,
                &bridge,
                &effects,
            )? {
                LoadedPlugin::Js(handle) => {
                    schemas.push(handle.metadata.config_schema.clone());
                    loaded_js.insert(spec.clone(), handle);
                }
                LoadedPlugin::Wasm(handle) => {
                    schemas.push(handle.metadata.config_schema.clone());
                    loaded_wasm.insert(handle.metadata.id.clone(), handle.clone());
                    loaded_wasm.insert(spec.clone(), handle);
                }
            }
        }

        let keymap = self.bind_keymap(&config.slots.keymap, &loaded_js)?;
        let preedit =
            self.bind_preedit(&config.slots.preedit, &loaded_js, &loaded_wasm, &loaded_native)?;
        let segmenter = self.bind_segmenter(
            &config.slots.segmenter,
            &loaded_js,
            &loaded_wasm,
            &loaded_native,
        )?;
        let converter = self.bind_converter(
            &config.slots.converter,
            &loaded_js,
            &loaded_wasm,
            &loaded_native,
        )?;
        let layout = self.bind_layout(&config.slots.layout, &loaded_js)?;

        for mw_spec in config.middlewares.all_unique_ids() {
            if let Some(prefix) = mw_spec.split('.').next()
                && !native_services.contains_key(prefix)
                && let Some(entry) = native_index
                    .values()
                    .find(|e| e.metadata.id.split('.').next() == Some(prefix))
            {
                let _ = self.get_or_instantiate_native(
                    &entry.lib_path,
                    &entry.lib,
                    &config,
                    &mut native_instances,
                    &mut native_services,
                    &mut schemas,
                    &effects,
                )?;
            }
            if loaded_js.contains_key(&mw_spec) {
                continue;
            }
            match self.resolve_and_load_plugin(
                &mw_spec,
                gen_id,
                &config,
                &search_dirs,
                &bridge,
                &effects,
            )? {
                LoadedPlugin::Js(handle) => {
                    schemas.push(handle.metadata.config_schema.clone());
                    loaded_js.insert(mw_spec, handle);
                }
                LoadedPlugin::Wasm(_) => {
                    anyhow::bail!("middleware '{mw_spec}' must be a JS/TS plugin");
                }
            }
        }
        let middlewares = self.bind_middlewares(&config, &loaded_js)?;

        let new_gen = Arc::new(LoadedGeneration {
            id: gen_id,
            config,
            slots: ActiveSlots {
                keymap: Arc::new(SafeKeymapSlot {
                    primary: keymap,
                    faulted: AtomicBool::new(false),
                }),
                preedit: Arc::new(SafePreeditSlot {
                    primary: preedit,
                    faulted: AtomicBool::new(false),
                }),
                segmenter: Arc::new(SafeSegmenterSlot {
                    primary: segmenter,
                    faulted: AtomicBool::new(false),
                }),
                converter: Arc::new(SafeConverterSlot {
                    primary: converter,
                    faulted: AtomicBool::new(false),
                }),
                layout: Arc::new(SafeLayoutSlot {
                    primary: layout,
                    faulted: AtomicBool::new(false),
                }),
                middlewares,
            },
            schemas,
            wasm_plugins: loaded_wasm,
            native_services,
            effects,
        });

        let new_initial_state = new_gen.config.runtime.initial_ime_state;
        let prev = {
            let mut guard = self.generation.write().expect("gen lock poisoned");
            guard.replace(new_gen)
        };
        if let Some(old_gen) = prev {
            old_gen.effects.rollback();
            if old_gen.config.runtime.initial_ime_state != new_initial_state {
                let target_mode = new_initial_state.to_input_mode();
                let sessions_guard = self.sessions.read().expect("sessions lock poisoned");
                for session_arc in sessions_guard.values() {
                    let mut st = session_arc.lock().expect("session lock poisoned");
                    if st.phase == SessionPhase::Idle && st.preedit.text.is_empty() {
                        st.mode = target_mode.clone();
                    }
                }
            }
        }

        info!(generation = gen_id, "keybay generation mounted");
        Ok(())
    }

    pub fn start_watcher(self: &Arc<Self>) -> Result<()> {
        let mut watch_paths = vec![self.config_dir.clone()];
        let plugins_dir = self.config_dir.join("plugins");
        if plugins_dir.exists() {
            watch_paths.push(plugins_dir);
        }
        if let Some(share_keybay) = self.modules_dir.parent() {
            let share_plugins = share_keybay.join("plugins");
            if share_plugins.exists() {
                watch_paths.push(share_plugins);
            }
        }
        for mroot in self.collect_module_roots() {
            if mroot.exists() {
                watch_paths.push(mroot);
            }
        }
        if let Some(active_gen) = self.generation.read().expect("gen lock poisoned").as_ref() {
            for p in self.collect_plugin_dirs(&active_gen.config) {
                if p.exists() && !watch_paths.contains(&p) {
                    watch_paths.push(p);
                }
            }
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
        })?;

        for path in &watch_paths {
            if path.exists() {
                let _ = watcher.watch(path, RecursiveMode::Recursive);
            }
        }

        let engine_weak = Arc::downgrade(self);
        let stop = self.watcher_stop.clone();
        std::thread::Builder::new()
            .name("keybay-watcher".into())
            .spawn(move || {
                let mut last_trigger: Option<Instant> = None;
                while !stop.load(Ordering::Relaxed) {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(Ok(event)) => {
                            let relevant = matches!(
                                event.kind,
                                EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_)
                            );
                            if relevant {
                                last_trigger = Some(Instant::now());
                            }
                        }
                        Ok(Err(e)) => warn!("file watcher error: {e}"),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }

                    if let Some(t) = last_trigger
                        && t.elapsed() >= Duration::from_millis(60)
                    {
                        last_trigger = None;
                        if let Some(engine) = engine_weak.upgrade() {
                            let _ = engine.reload_from_disk();
                        } else {
                            break;
                        }
                    }
                }
            })?;

        *self.watcher_handle.lock().expect("watcher lock poisoned") = Some(watcher);
        Ok(())
    }

    pub fn initial_input_mode(&self) -> InputMode {
        self.generation
            .read()
            .expect("gen lock poisoned")
            .as_ref()
            .map(|g| g.config.runtime.initial_ime_state.to_input_mode())
            .unwrap_or(InputMode::Hiragana)
    }

    pub fn create_session(&self, session_id: u64) {
        let mode = self.initial_input_mode();
        let mut guard = self.sessions.write().expect("sessions lock poisoned");
        guard.insert(
            session_id,
            Arc::new(Mutex::new(SessionState::with_initial_mode(session_id, mode))),
        );
    }

    pub fn remove_session(&self, session_id: u64) {
        if let Ok(active_gen) = self.current_generation() {
            active_gen.slots.converter.close_session(session_id);
        }
        self.sessions
            .write()
            .expect("sessions lock poisoned")
            .remove(&session_id);
        self.pending_snapshots
            .lock()
            .expect("pending snapshots lock poisoned")
            .remove(&session_id);
    }

    pub fn handle_key(&self, session_id: u64, key: &RawKeyEvent) -> Result<RenderSnapshot> {
        let active_gen = self.current_generation()?;
        let session_arc = self.get_or_create_session(session_id);
        let mut session = session_arc.lock().expect("session lock poisoned");
        let snap = Kernel::handle_key(&active_gen.slots, &mut session, key)?;
        self.logger.log(
            session_id,
            session.epoch,
            "key",
            serde_json::json!({
                "keysym": key.keysym,
                "utf8": key.utf8,
                "consumed": snap.consumed,
                "commit": snap.commit_text,
            }),
        );
        Ok(snap)
    }

    pub fn apply_intents(&self, session_id: u64, intents: &[Intent]) -> Result<RenderSnapshot> {
        let active_gen = self.current_generation()?;
        let session_arc = self.get_or_create_session(session_id);
        let mut session = session_arc.lock().expect("session lock poisoned");
        Kernel::apply_intents(&active_gen.slots, &mut session, intents)
    }

    pub fn select_candidate(&self, session_id: u64, global_index: usize) -> Result<RenderSnapshot> {
        self.apply_intents(
            session_id,
            &[
                Intent::SelectCandidate {
                    index: global_index,
                },
                Intent::CommitFirstSegment,
            ],
        )
    }

    pub fn select_candidate_by_id(&self, session_id: u64, id: i32) -> Result<RenderSnapshot> {
        self.apply_intents(session_id, &[Intent::SelectCandidateById { id }])
    }

    pub fn page_candidates(&self, session_id: u64, prev: bool) -> Result<RenderSnapshot> {
        self.apply_intents(
            session_id,
            &[if prev {
                Intent::PrevPage
            } else {
                Intent::NextPage
            }],
        )
    }

    pub fn reset_session(&self, session_id: u64) -> Result<RenderSnapshot> {
        if let Ok(active_gen) = self.current_generation() {
            let _ = active_gen.slots.converter.reset_session(session_id);
        }
        self.apply_intents(session_id, &[Intent::ClearAll])
    }

    pub fn set_surrounding(
        &self,
        session_id: u64,
        text: String,
        cursor: u32,
        anchor: u32,
    ) {
        let session_arc = self.get_or_create_session(session_id);
        let mut session = session_arc.lock().expect("session lock poisoned");
        session.surrounding_text = Some(text);
        session.surrounding_cursor = cursor;
        session.surrounding_anchor = anchor;
    }

    pub fn poll_snapshot(&self, session_id: u64) -> Option<RenderSnapshot> {
        self.pending_snapshots
            .lock()
            .expect("pending snapshots lock poisoned")
            .remove(&session_id)
    }

    pub fn push_async_candidates(
        &self,
        session_id: u64,
        epoch: u64,
        segment_idx: usize,
        candidates: Vec<Candidate>,
        replace: bool,
    ) -> Result<bool> {
        let active_gen = self.current_generation()?;
        let session_arc = {
            let guard = self.sessions.read().expect("sessions lock poisoned");
            guard.get(&session_id).cloned()
        };
        let Some(session_arc) = session_arc else {
            return Ok(false);
        };
        let mut session = session_arc.lock().expect("session lock poisoned");
        if session.epoch != epoch {
            return Ok(false);
        }
        let render = Kernel::apply_intents(
            &active_gen.slots,
            &mut session,
            &[Intent::MergeAsyncCandidates {
                epoch,
                segment_idx,
                candidates,
                replace,
            }],
        )?;
        self.pending_snapshots
            .lock()
            .expect("pending snapshots lock poisoned")
            .insert(session_id, render);
        if let Some(cb) = self.wakeup_cb.read().expect("wakeup lock poisoned").as_ref() {
            cb(session_id);
        }
        Ok(true)
    }

    pub(super) fn broadcast_async_candidates(
        &self,
        epoch: u64,
        segment_idx: usize,
        candidates: Vec<Candidate>,
        replace: bool,
    ) {
        let ids: Vec<u64> = self
            .sessions
            .read()
            .expect("sessions lock poisoned")
            .keys()
            .copied()
            .collect();
        for sid in ids {
            let _ = self.push_async_candidates(sid, epoch, segment_idx, candidates.clone(), replace);
        }
    }

    pub fn status(&self) -> EngineStatus {
        let gen_opt = self.generation.read().expect("gen lock poisoned").clone();
        let last_err = self
            .last_reload_error
            .read()
            .expect("error lock poisoned")
            .clone();
        let mut active_slots = HashMap::new();
        let mut active_middlewares = MiddlewaresConfig::default();
        let mut gen_id = 0;
        let mut services = self.native_registry.list_ids();
        if let Some(active_gen) = gen_opt {
            gen_id = active_gen.id;
            active_slots.insert("keymap".into(), active_gen.slots.keymap.id().to_string());
            active_slots.insert("preedit".into(), active_gen.slots.preedit.id().to_string());
            active_slots.insert("segmenter".into(), active_gen.slots.segmenter.id().to_string());
            active_slots.insert("converter".into(), active_gen.slots.converter.id().to_string());
            active_slots.insert("layout".into(), active_gen.slots.layout.id().to_string());
            active_middlewares = active_gen.config.middlewares.clone();
            for k in active_gen.native_services.keys() {
                if !services.contains(k) {
                    services.push(k.clone());
                }
            }
        }
        EngineStatus {
            generation: gen_id,
            active_slots,
            active_middlewares,
            faulted_slots: Vec::new(),
            native_services: services,
            last_reload_error: last_err,
        }
    }

    pub fn schemas(&self) -> Vec<ConfigSchema> {
        self.generation
            .read()
            .expect("gen lock poisoned")
            .as_ref()
            .map(|g| g.schemas.clone())
            .unwrap_or_default()
    }

    pub fn catalog(&self) -> PluginCatalog {
        let config = self
            .generation
            .read()
            .expect("gen lock poisoned")
            .as_ref()
            .map(|g| g.config.clone())
            .unwrap_or_else(|| {
                let p = self.config_path();
                if p.exists()
                    && let Ok(raw) = std::fs::read_to_string(&p)
                    && let Ok(parsed) = KeybayConfig::parse_toml(&raw)
                {
                    return parsed;
                }
                KeybayConfig::default()
            });

        let active_slots = config.slots.clone();
        let active_middlewares = config.middlewares.clone();
        let mut plugins = Vec::new();
        let mut seen_ids = HashSet::new();

        self.collect_builtin_catalog(&mut plugins, &mut seen_ids);
        self.collect_imported_module_catalog(&mut plugins, &mut seen_ids);
        self.collect_external_catalog(&config, &mut plugins, &mut seen_ids);

        PluginCatalog {
            plugins,
            active_slots,
            active_middlewares,
            status: self.status(),
        }
    }

    pub fn invoke_custom_action(
        &self,
        plugin_id: &str,
        action_id: &str,
        payload: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let req = serde_json::json!({
            "action_id": action_id,
            "payload": payload,
        })
        .to_string();

        // 1) Try already-loaded native service instance in the active generation.
        let active_opt = self.generation.read().expect("gen lock poisoned").clone();
        if let Some(active_gen) = active_opt.as_ref() {
            let prefix = plugin_id.split('.').next().unwrap_or(plugin_id);
            let inst_opt = active_gen
                .native_services
                .get(plugin_id)
                .or_else(|| active_gen.native_services.get(prefix))
                .cloned();
            if let Some(inst) = inst_opt {
                let raw = inst.call(plugin_id, "custom_action", &req)?;
                return Ok(serde_json::from_str(&raw)
                    .unwrap_or_else(|_| serde_json::json!({ "message": raw })));
            }
        }

        // 2) Fallback: locate external native module/plugin in discovered roots and invoke directly.
        let cfg = active_opt
            .as_ref()
            .map(|g| g.config.clone())
            .unwrap_or_else(|| {
                let p = self.config_path();
                if p.exists()
                    && let Ok(raw) = std::fs::read_to_string(&p)
                    && let Ok(parsed) = KeybayConfig::parse_toml(&raw)
                {
                    return parsed;
                }
                KeybayConfig::default()
            });
        let plugin_dirs = self.collect_plugin_dirs(&cfg);
        let native_index = self.index_external_native_plugins(&plugin_dirs);
        if let Some(entry) = native_index.get(plugin_id) {
            let mut cfg_map = serde_json::Map::new();
            for meta in &entry.lib.manifest.plugins {
                let user_cfg = cfg.plugin_json_config(&meta.id);
                let validated =
                    keybay_kernel::validate_and_fill_defaults(&meta.config_schema, &user_cfg)?;
                cfg_map.insert(meta.id.clone(), validated);
            }
            let inst = entry
                .lib
                .instantiate(&serde_json::Value::Object(cfg_map).to_string())?;
            let raw = inst.call(plugin_id, "custom_action", &req)?;
            return Ok(serde_json::from_str(&raw)
                .unwrap_or_else(|_| serde_json::json!({ "message": raw })));
        }

        anyhow::bail!("plugin '{plugin_id}' does not support custom action '{action_id}'")
    }

    fn current_generation(&self) -> Result<Arc<LoadedGeneration>> {
        self.generation
            .read()
            .expect("gen lock poisoned")
            .clone()
            .ok_or_else(|| anyhow!("keybay engine has no active generation"))
    }

    fn get_or_create_session(&self, session_id: u64) -> Arc<Mutex<SessionState>> {
        if let Some(existing) = self
            .sessions
            .read()
            .expect("sessions lock poisoned")
            .get(&session_id)
            .cloned()
        {
            return existing;
        }
        let mode = self.initial_input_mode();
        let mut guard = self.sessions.write().expect("sessions lock poisoned");
        guard
            .entry(session_id)
            .or_insert_with(|| Arc::new(Mutex::new(SessionState::with_initial_mode(session_id, mode))))
            .clone()
    }
}

impl Drop for KeybayEngine {
    fn drop(&mut self) {
        self.watcher_stop.store(true, Ordering::Relaxed);
        if let Some(active_gen) = self.generation.write().expect("gen lock poisoned").take() {
            active_gen.effects.rollback();
        }
        self.native_registry.shutdown_all();
    }
}

fn dirs_log_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("keybay/logs/session.jsonl");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(".local/share/keybay/logs/session.jsonl");
    }
    PathBuf::from("/tmp/keybay-session.jsonl")
}

pub fn default_config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("keybay");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(".config/keybay");
    }
    PathBuf::from("/tmp/keybay-config")
}
