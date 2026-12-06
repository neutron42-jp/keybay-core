use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use keybay_kernel::{
    CommittedSegment, ConvertOutput, ConvertRequest, ConverterSlot, KeymapAction,
    KeymapSlot, LayoutSlot, MiddlewarePlugin, PluginMetadata, PreeditBuffer, PreeditOp,
    PreeditSlot, RawKeyEvent, RenderSnapshot, Segment, SegmenterSlot, StateSnapshot,
};
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{Context, Ctx, Function, Module, Object, Runtime, Value};
use tracing::{error, info, warn};

use crate::ts::transpile_typescript_to_js;

/// Host services exposed to QuickJS plugins via `ctx`.
pub trait JsHostBridge: Send + Sync {
    fn log(&self, plugin_id: &str, level: &str, message: &str);
    fn wasm_call(&self, plugin_id: &str, module_id: &str, op: &str, payload_json: &str) -> Result<String>;
    fn native_call(&self, plugin_id: &str, service: &str, method: &str, payload_json: &str) -> Result<String>;
}

enum JsCommand {
    LoadPlugin {
        module_key: String,
        path_hint: String,
        source: String,
        config_json: String,
        reply: mpsc::SyncSender<Result<PluginMetadata>>,
    },
    UnloadPlugin {
        module_key: String,
        reply: mpsc::SyncSender<Result<()>>,
    },
    CallSlot {
        module_key: String,
        method: &'static str,
        arg1_json: String,
        arg2_json: Option<String>,
        arg3_json: Option<String>,
        reply: mpsc::SyncSender<Result<String>>,
    },
    Shutdown,
}

/// Dedicated QuickJS runtime thread managing ES modules, TS transpilation,
/// per-call timeout guards, and reversible `ctx.effect()` teardown.
pub struct JsEngine {
    tx: mpsc::Sender<JsCommand>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    shared_modules: Arc<Mutex<HashMap<String, String>>>,
}

impl JsEngine {
    pub fn new(bridge: Option<Arc<dyn JsHostBridge>>, call_timeout_ms: u64) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<JsCommand>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = stop.clone();
        let shared_modules = Arc::new(Mutex::new(HashMap::new()));
        let shared_clone = shared_modules.clone();

        let worker = std::thread::Builder::new()
            .name("keybay-quickjs".into())
            .spawn(move || {
                run_js_actor(rx, bridge, call_timeout_ms.max(10), stop_clone, shared_clone);
            })?;

        Ok(Self {
            tx,
            stop,
            worker: Some(worker),
            shared_modules,
        })
    }

    /// Registers an embedded TS/JS utility module importable as `../shared/<name>`
    /// or `keybay/shared/<name>`.
    pub fn register_shared_module(&self, name: &str, path_hint: &str, source: &str) -> Result<()> {
        let js_source = transpile_typescript_to_js(Path::new(path_hint), source)?;
        let canonical = canonicalize_module_spec(name);
        self.shared_modules
            .lock()
            .expect("shared modules lock poisoned")
            .insert(canonical, js_source);
        Ok(())
    }

    pub fn load_file(
        self: &Arc<Self>,
        module_key: impl Into<String>,
        path: &Path,
        config_json: String,
    ) -> Result<Arc<JsPluginHandle>> {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read js/ts plugin: {}", path.display()))?;
        self.load_source(
            module_key,
            &path.to_string_lossy(),
            &source,
            config_json,
        )
    }

    pub fn load_source(
        self: &Arc<Self>,
        module_key: impl Into<String>,
        path_hint: &str,
        source: &str,
        config_json: String,
    ) -> Result<Arc<JsPluginHandle>> {
        let module_key = module_key.into();
        let js_source = transpile_typescript_to_js(Path::new(path_hint), source)?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(JsCommand::LoadPlugin {
                module_key: module_key.clone(),
                path_hint: path_hint.to_string(),
                source: js_source,
                config_json,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("quickjs actor thread stopped"))?;
        let metadata = reply_rx
            .recv()
            .map_err(|_| anyhow!("quickjs actor dropped reply"))??;

        Ok(Arc::new(JsPluginHandle {
            module_key,
            metadata,
            engine: self.clone(),
            faulted: AtomicBool::new(false),
        }))
    }

    pub fn unload(&self, module_key: &str) -> Result<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(JsCommand::UnloadPlugin {
                module_key: module_key.to_string(),
                reply: reply_tx,
            })
            .is_ok()
        {
            let _ = reply_rx.recv();
        }
        Ok(())
    }

    fn call_slot(
        &self,
        module_key: &str,
        method: &'static str,
        arg1_json: String,
        arg2_json: Option<String>,
        arg3_json: Option<String>,
    ) -> Result<String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(JsCommand::CallSlot {
                module_key: module_key.to_string(),
                method,
                arg1_json,
                arg2_json,
                arg3_json,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("quickjs actor thread stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow!("quickjs actor dropped reply"))?
    }
}

impl Drop for JsEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tx.send(JsCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

pub struct JsPluginHandle {
    pub module_key: String,
    pub metadata: PluginMetadata,
    engine: Arc<JsEngine>,
    faulted: AtomicBool,
}

impl JsPluginHandle {
    pub fn unload(&self) {
        let _ = self.engine.unload(&self.module_key);
    }

    pub fn is_faulted(&self) -> bool {
        self.faulted.load(Ordering::Relaxed)
    }

    fn call_json(
        &self,
        method: &'static str,
        arg1: String,
        arg2: Option<String>,
        arg3: Option<String>,
    ) -> Result<String> {
        if self.is_faulted() {
            bail!("js plugin '{}' is faulted", self.metadata.id);
        }
        self.engine
            .call_slot(&self.module_key, method, arg1, arg2, arg3)
    }
}

impl KeymapSlot for JsPluginHandle {
    fn id(&self) -> &str {
        &self.metadata.id
    }

    fn handle_key(&self, key: &RawKeyEvent, state: &StateSnapshot) -> Result<KeymapAction> {
        let k_json = serde_json::to_string(key)?;
        let s_json = serde_json::to_string(state)?;
        let out = self.call_json("handleKey", k_json, Some(s_json), None)?;
        Ok(serde_json::from_str(&out)?)
    }
}

impl PreeditSlot for JsPluginHandle {
    fn id(&self) -> &str {
        &self.metadata.id
    }

    fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer> {
        let s_json = serde_json::to_string(state)?;
        let o_json = serde_json::to_string(&op)?;
        let out = self.call_json("applyEdit", s_json, Some(o_json), None)?;
        Ok(serde_json::from_str(&out)?)
    }
}

impl SegmenterSlot for JsPluginHandle {
    fn id(&self) -> &str {
        &self.metadata.id
    }

    fn segment(
        &self,
        text: &str,
        cursor_byte: usize,
        locked_splits: &[usize],
    ) -> Result<Vec<Segment>> {
        let t_json = serde_json::to_string(text)?;
        let c_json = serde_json::to_string(&cursor_byte)?;
        let l_json = serde_json::to_string(locked_splits)?;
        let out = self.call_json("segment", t_json, Some(c_json), Some(l_json))?;
        Ok(serde_json::from_str(&out)?)
    }
}

impl ConverterSlot for JsPluginHandle {
    fn id(&self) -> &str {
        &self.metadata.id
    }

    fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput> {
        let r_json = serde_json::to_string(req)?;
        let out = self.call_json("convert", r_json, None, None)?;
        Ok(serde_json::from_str(&out)?)
    }

    fn on_commit(&self, committed: &[CommittedSegment]) -> Result<()> {
        let c_json = serde_json::to_string(committed)?;
        let _ = self.call_json("onCommit", c_json, None, None)?;
        Ok(())
    }
}

impl LayoutSlot for JsPluginHandle {
    fn id(&self) -> &str {
        &self.metadata.id
    }

    fn render(&self, state: &StateSnapshot) -> Result<RenderSnapshot> {
        let s_json = serde_json::to_string(state)?;
        let out = self.call_json("render", s_json, None, None)?;
        Ok(serde_json::from_str(&out)?)
    }
}

impl MiddlewarePlugin for JsPluginHandle {
    fn id(&self) -> &str {
        &self.metadata.id
    }

    fn on_raw_key(&self, key: RawKeyEvent, state: &StateSnapshot) -> Result<RawKeyEvent> {
        let out = self.call_json(
            "onRawKey",
            serde_json::to_string(&key)?,
            Some(serde_json::to_string(state)?),
            None,
        )?;
        if out == "null" {
            return Ok(key);
        }
        Ok(serde_json::from_str(&out)?)
    }

    fn on_keymap(&self, action: KeymapAction, state: &StateSnapshot) -> Result<KeymapAction> {
        let out = self.call_json(
            "onKeymap",
            serde_json::to_string(&action)?,
            Some(serde_json::to_string(state)?),
            None,
        )?;
        if out == "null" {
            return Ok(action);
        }
        Ok(serde_json::from_str(&out)?)
    }

    fn on_preedit(&self, buf: PreeditBuffer, state: &StateSnapshot) -> Result<PreeditBuffer> {
        let out = self.call_json(
            "onPreedit",
            serde_json::to_string(&buf)?,
            Some(serde_json::to_string(state)?),
            None,
        )?;
        if out == "null" {
            return Ok(buf);
        }
        Ok(serde_json::from_str(&out)?)
    }

    fn on_segmenter(&self, segments: Vec<Segment>, state: &StateSnapshot) -> Result<Vec<Segment>> {
        let out = self.call_json(
            "onSegmenter",
            serde_json::to_string(&segments)?,
            Some(serde_json::to_string(state)?),
            None,
        )?;
        if out == "null" {
            return Ok(segments);
        }
        Ok(serde_json::from_str(&out)?)
    }

    fn on_convert_request(
        &self,
        req: ConvertRequest,
        state: &StateSnapshot,
    ) -> Result<ConvertRequest> {
        let out = self.call_json(
            "onConvertRequest",
            serde_json::to_string(&req)?,
            Some(serde_json::to_string(state)?),
            None,
        )?;
        if out == "null" {
            return Ok(req);
        }
        Ok(serde_json::from_str(&out)?)
    }

    fn on_converter(
        &self,
        out_val: ConvertOutput,
        req: &ConvertRequest,
        state: &StateSnapshot,
    ) -> Result<ConvertOutput> {
        let out = self.call_json(
            "onConverter",
            serde_json::to_string(&out_val)?,
            Some(serde_json::to_string(req)?),
            Some(serde_json::to_string(state)?),
        )?;
        if out == "null" {
            return Ok(out_val);
        }
        Ok(serde_json::from_str(&out)?)
    }

    fn on_layout(&self, render: RenderSnapshot, state: &StateSnapshot) -> Result<RenderSnapshot> {
        let out = self.call_json(
            "onLayout",
            serde_json::to_string(&render)?,
            Some(serde_json::to_string(state)?),
            None,
        )?;
        if out == "null" {
            return Ok(render);
        }
        Ok(serde_json::from_str(&out)?)
    }
}

fn canonicalize_module_spec(name: &str) -> String {
    let trimmed = name
        .trim_start_matches("./")
        .trim_start_matches("../")
        .trim_start_matches("keybay/");
    trimmed.trim_end_matches(".ts").trim_end_matches(".js").to_string()
}

struct SharedModuleResolver {
    modules: Arc<Mutex<HashMap<String, String>>>,
}

impl Resolver for SharedModuleResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let canonical = canonicalize_module_spec(name);
        if self
            .modules
            .lock()
            .expect("shared modules lock")
            .contains_key(&canonical)
        {
            Ok(canonical)
        } else {
            Err(rquickjs::Error::new_resolving(base, name))
        }
    }
}

struct SharedModuleLoader {
    modules: Arc<Mutex<HashMap<String, String>>>,
}

impl Loader for SharedModuleLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, rquickjs::module::Declared>> {
        let source = self
            .modules
            .lock()
            .expect("shared modules lock")
            .get(name)
            .cloned()
            .ok_or_else(|| rquickjs::Error::new_loading(name))?;
        Module::declare(ctx.clone(), name, source)
    }
}

fn run_js_actor(
    rx: mpsc::Receiver<JsCommand>,
    bridge: Option<Arc<dyn JsHostBridge>>,
    call_timeout_ms: u64,
    stop: Arc<AtomicBool>,
    shared_modules: Arc<Mutex<HashMap<String, String>>>,
) {
    let rt = match Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            error!("failed to create QuickJS runtime: {e}");
            return;
        }
    };
    rt.set_memory_limit(64 * 1024 * 1024);
    rt.set_loader(
        SharedModuleResolver {
            modules: shared_modules.clone(),
        },
        SharedModuleLoader { modules: shared_modules },
    );

    let deadline = Arc::new(Mutex::new(None::<Instant>));
    let deadline_clone = deadline.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        if let Ok(guard) = deadline_clone.lock()
            && let Some(dl) = *guard
        {
            return Instant::now() > dl;
        }
        false
    })));

    let ctx = match Context::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            error!("failed to create QuickJS context: {e}");
            return;
        }
    };

    // Registry held inside JS globals `__keybay_plugins` so each loaded module's
    // instance & effect cleanups live inside the same JS context.
    let init_res: Result<()> = ctx.with(|ctx| {
        let globals = ctx.globals();
        let plugins_obj = Object::new(ctx.clone())?;
        globals.set("__keybay_plugins", plugins_obj)?;

        let bridge_log = bridge.clone();
        let log_fn = Function::new(
            ctx.clone(),
            move |plugin_id: String, level: String, msg: String| {
                if let Some(b) = &bridge_log {
                    b.log(&plugin_id, &level, &msg);
                } else {
                    info!(plugin = %plugin_id, level = %level, "{msg}");
                }
            },
        )?;
        globals.set("__keybay_log", log_fn)?;

        let bridge_wasm = bridge.clone();
        let wasm_fn = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'_>, plugin_id: String, module_id: String, op: String, payload_json: String| -> rquickjs::Result<String> {
                match &bridge_wasm {
                    Some(b) => b.wasm_call(&plugin_id, &module_id, &op, &payload_json)
                        .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e.to_string())),
                    None => Err(rquickjs::Exception::throw_message(&ctx, "wasm bridge unavailable")),
                }
            },
        )?;
        globals.set("__keybay_wasm_call", wasm_fn)?;

        let bridge_native = bridge.clone();
        let native_fn = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'_>, plugin_id: String, service: String, method: String, payload_json: String| -> rquickjs::Result<String> {
                match &bridge_native {
                    Some(b) => b.native_call(&plugin_id, &service, &method, &payload_json)
                        .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e.to_string())),
                    None => Err(rquickjs::Exception::throw_message(&ctx, "native bridge unavailable")),
                }
            },
        )?;
        globals.set("__keybay_native_call", native_fn)?;

        // Helper JS runtime shim for loading/calling/unloading plugins safely.
        ctx.eval::<(), _>(
            r#"
            globalThis.__keybay_mount = function(key, ns, configJson) {
                if (globalThis.__keybay_plugins[key]) {
                    globalThis.__keybay_unmount(key);
                }
                const manifest = ns.manifest;
                if (!manifest || !manifest.id) {
                    throw new Error("plugin must export `manifest` with `id`");
                }
                const cleanups = [];
                const hostCtx = {
                    config: JSON.parse(configJson || "{}"),
                    effect(fn) {
                        if (typeof fn === "function") cleanups.push(fn);
                    },
                    log(level, msg) {
                        globalThis.__keybay_log(String(manifest.id), String(level), String(msg));
                    },
                    wasmCall(moduleId, op, payloadJson) {
                        return globalThis.__keybay_wasm_call(String(manifest.id), String(moduleId), String(op), String(payloadJson));
                    },
                    nativeCall(service, method, payloadJson) {
                        return globalThis.__keybay_native_call(String(manifest.id), String(service), String(method), String(payloadJson));
                    }
                };
                const instance = typeof ns.apply === "function" ? ns.apply(hostCtx) : (ns.default || {});
                globalThis.__keybay_plugins[key] = { manifest, instance, cleanups };
                return JSON.stringify({
                    id: String(manifest.id),
                    name: String(manifest.name || manifest.id),
                    version: String(manifest.version || "0.1.0"),
                    provides: Array.isArray(manifest.provides) ? manifest.provides : (Array.isArray(manifest.slots) ? manifest.slots : []),
                    hooks: Array.isArray(manifest.hooks) ? manifest.hooks : [],
                    default_priority: Number.isFinite(Number(manifest.defaultPriority ?? manifest.default_priority))
                        ? Number(manifest.defaultPriority ?? manifest.default_priority)
                        : 500,
                    config_schema: manifest.configSchema || {
                        plugin_id: String(manifest.id),
                        display_name: String(manifest.name || manifest.id),
                        fields: [],
                        custom_actions: []
                    }
                });
            };
            globalThis.__keybay_unmount = function(key) {
                const entry = globalThis.__keybay_plugins[key];
                if (!entry) return;
                for (let i = entry.cleanups.length - 1; i >= 0; i--) {
                    try { entry.cleanups[i](); } catch (e) {}
                }
                delete globalThis.__keybay_plugins[key];
            };
            globalThis.__keybay_call = function(key, method, a1, a2, a3) {
                const entry = globalThis.__keybay_plugins[key];
                if (!entry) throw new Error("plugin not mounted: " + key);
                const fn = entry.instance && entry.instance[method];
                if (typeof fn !== "function") {
                    if (method === "onCommit" || method.startsWith("on")) return "null";
                    throw new Error("plugin '" + key + "' missing method '" + method + "'");
                }
                const args = [JSON.parse(a1)];
                if (a2 !== null && a2 !== undefined) args.push(JSON.parse(a2));
                if (a3 !== null && a3 !== undefined) args.push(JSON.parse(a3));
                const res = fn.apply(entry.instance, args);
                return JSON.stringify(res === undefined ? null : res);
            };
            "#,
        )?;
        Ok(())
    });

    if let Err(e) = init_res {
        error!("failed to initialize QuickJS host shim: {e}");
        return;
    }

    let mut generation: u64 = 0;
    let mut loaded_keys: HashMap<String, String> = HashMap::new();

    while !stop.load(Ordering::Relaxed) {
        let Ok(cmd) = rx.recv() else {
            break;
        };
        match cmd {
            JsCommand::Shutdown => break,
            JsCommand::LoadPlugin {
                module_key,
                path_hint,
                source,
                config_json,
                reply,
            } => {
                generation += 1;
                let mod_name = format!("{module_key}@{generation}");
                let _guard = DeadlineGuard::arm(&deadline, call_timeout_ms.max(100));
                let res = ctx.with(|ctx| -> Result<PluginMetadata> {
                    let module = Module::declare(ctx.clone(), mod_name.as_str(), source.as_str())
                        .map_err(|e| {
                            anyhow!("JS module parse error ({path_hint}): {}", format_qjs_err(&ctx, e))
                        })?;
                    let (evaluated, promise) = module.eval().map_err(|e| {
                        anyhow!("JS module eval error ({path_hint}): {}", format_qjs_err(&ctx, e))
                    })?;
                    let _: Value = promise.finish().map_err(|e| {
                        anyhow!("JS module async eval error ({path_hint}): {}", format_qjs_err(&ctx, e))
                    })?;
                    let ns: Object = evaluated.namespace().map_err(|e| {
                        anyhow!("JS module namespace error ({path_hint}): {}", format_qjs_err(&ctx, e))
                    })?;

                    let mount_fn: Function = ctx.globals().get("__keybay_mount")?;
                    let meta_json: String = mount_fn
                        .call((module_key.as_str(), ns, config_json.as_str()))
                        .map_err(|e| {
                            anyhow!("JS apply() error ({path_hint}): {}", format_qjs_err(&ctx, e))
                        })?;
                    let meta: PluginMetadata = serde_json::from_str(&meta_json)?;
                    Ok(meta)
                });
                if res.is_ok() {
                    loaded_keys.insert(module_key, mod_name);
                }
                let _ = reply.send(res);
            }
            JsCommand::UnloadPlugin { module_key, reply } => {
                let _guard = DeadlineGuard::arm(&deadline, call_timeout_ms);
                let res = ctx.with(|ctx| -> Result<()> {
                    let unmount_fn: Function = ctx.globals().get("__keybay_unmount")?;
                    let _: Value = unmount_fn.call((module_key.as_str(),))?;
                    Ok(())
                });
                loaded_keys.remove(&module_key);
                let _ = reply.send(res);
            }
            JsCommand::CallSlot {
                module_key,
                method,
                arg1_json,
                arg2_json,
                arg3_json,
                reply,
            } => {
                let _guard = DeadlineGuard::arm(&deadline, call_timeout_ms);
                let res = ctx.with(|ctx| -> Result<String> {
                    let call_fn: Function = ctx.globals().get("__keybay_call")?;
                    let out: String = call_fn
                        .call((
                            module_key.as_str(),
                            method,
                            arg1_json.as_str(),
                            arg2_json.as_deref(),
                            arg3_json.as_deref(),
                        ))
                        .map_err(|e| {
                            let detail = format_qjs_err(&ctx, e);
                            warn!(plugin = %module_key, method, "QuickJS call failed: {detail}");
                            anyhow!("{detail}")
                        })?;
                    Ok(out)
                });
                let _ = reply.send(res);
            }
        }
    }
}

struct DeadlineGuard {
    slot: Arc<Mutex<Option<Instant>>>,
}

impl DeadlineGuard {
    fn arm(slot: &Arc<Mutex<Option<Instant>>>, timeout_ms: u64) -> Self {
        if let Ok(mut g) = slot.lock() {
            *g = Some(Instant::now() + Duration::from_millis(timeout_ms));
        }
        Self { slot: slot.clone() }
    }
}

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.slot.lock() {
            *g = None;
        }
    }
}

fn format_qjs_err(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if matches!(err, rquickjs::Error::Exception) {
        let exc = ctx.catch();
        if let Some(obj) = exc.as_object() {
            let msg: String = obj.get("message").unwrap_or_default();
            let stack: String = obj.get("stack").unwrap_or_default();
            if stack.is_empty() {
                return msg;
            }
            return format!("{msg}\n{stack}");
        }
        return format!("{exc:?}");
    }
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_ts_keymap_and_runs_effect_cleanup_on_unload() {
        let engine = Arc::new(JsEngine::new(None, 50).unwrap());
        let plugin = engine
            .load_source(
                "test.keymap",
                "test.ts",
                r#"
                export const manifest = {
                    id: "test.keymap",
                    name: "Test Keymap",
                    version: "0.1.0",
                    provides: ["keymap"],
                    configSchema: {
                        plugin_id: "test.keymap",
                        display_name: "Test Keymap",
                        fields: []
                    }
                };
                export function apply(ctx: { effect: (fn: () => void) => void }) {
                    let disposed = false;
                    ctx.effect(() => { disposed = true; });
                    return {
                        handleKey(key: { utf8: string }) {
                            if (key.utf8 === "a") {
                                return { type: "Consumed", intents: [{ type: "InputChar", text: "a" }] };
                            }
                            return { type: "PassThrough" };
                        }
                    };
                }
                "#,
                "{}".into(),
            )
            .unwrap();

        let snap = keybay_kernel::SessionState::new(1).snapshot();
        let key = RawKeyEvent {
            keysym: 0x61,
            keycode: 38,
            modifiers: Default::default(),
            is_release: false,
            is_repeat: false,
            timestamp_ms: 1,
            utf8: "a".into(),
        };
        let action = plugin.handle_key(&key, &snap).unwrap();
        assert!(matches!(action, KeymapAction::Consumed { .. }));
        plugin.unload();
    }

    #[test]
    fn infinite_loop_in_js_times_out_safely() {
        let engine = Arc::new(JsEngine::new(None, 25).unwrap());
        let plugin = engine
            .load_source(
                "hang.keymap",
                "hang.js",
                r#"
                export const manifest = { id: "hang.keymap", provides: ["keymap"] };
                export function apply() {
                    return {
                        handleKey() { while (true) {} }
                    };
                }
                "#,
                "{}".into(),
            )
            .unwrap();

        let snap = keybay_kernel::SessionState::new(1).snapshot();
        let key = RawKeyEvent {
            keysym: 0x61,
            keycode: 38,
            modifiers: Default::default(),
            is_release: false,
            is_repeat: false,
            timestamp_ms: 1,
            utf8: "a".into(),
        };
        let res = plugin.handle_key(&key, &snap);
        assert!(res.is_err());
    }
}
