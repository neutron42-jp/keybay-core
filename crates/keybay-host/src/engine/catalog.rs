use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use keybay_js::{JsEngine, JsPluginHandle};
use keybay_kernel::{
    ConfigSchema, ConverterSlot, EffectRegistry, KeybayConfig, KeymapSlot, LayoutSlot,
    MiddlewareHook, MiddlewarePipeline, MiddlewarePlugin, PluginMetadata, PreeditSlot,
    SegmenterSlot, SlotKind, validate_and_fill_defaults,
};
use keybay_wasm::{WasmHostBridge, WasmPluginHandle};
use tracing::warn;

use crate::fallback::SafeMiddlewarePlugin;
use crate::importer::discover_modules;
use crate::module_abi::{
    DynamicConverterSlot, DynamicPreeditSlot, DynamicSegmenterSlot, NativeModuleInstance,
    NativeModuleLibrary, plugin_provides,
};

use super::KeybayEngine;

const SHARED_KEYMAP_TS: &str = include_str!("../../../../plugins/shared/keymap.ts");
const SHARED_LAYOUT_TS: &str = include_str!("../../../../plugins/shared/layout.ts");

const BUILTIN_KEYMAP_TS: &str = include_str!("../../../../plugins/builtin/keymap-default.ts");
const BUILTIN_PREEDIT_TS: &str = include_str!("../../../../plugins/builtin/preedit-romaji.ts");
const BUILTIN_SEGMENTER_TS: &str = include_str!("../../../../plugins/builtin/segmenter-basic.ts");
const BUILTIN_CONVERTER_TS: &str = include_str!("../../../../plugins/builtin/converter-basic.ts");
const BUILTIN_LAYOUT_TS: &str = include_str!("../../../../plugins/builtin/layout-dynamic.ts");
const BUILTIN_MW_EMOJI_TS: &str = include_str!("../../../../plugins/builtin/mw-emoji-candidates.ts");
const BUILTIN_MW_DEDUP_TS: &str = include_str!("../../../../plugins/builtin/mw-cand-dedup.ts");
const BUILTIN_MW_CAP_EN_TS: &str = include_str!("../../../../plugins/builtin/mw-capitalize-en.ts");

pub(super) enum LoadedPlugin {
    Js(Arc<JsPluginHandle>),
    Wasm(Arc<WasmPluginHandle>),
}

pub(super) struct NativeIndexEntry {
    pub(super) lib_path: PathBuf,
    pub(super) lib: Arc<NativeModuleLibrary>,
    pub(super) metadata: PluginMetadata,
}

pub(super) struct NativeBindingSpec {
    pub(super) instance: Arc<NativeModuleInstance>,
    pub(super) metadata: PluginMetadata,
}

pub(super) fn register_shared_modules(js_engine: &JsEngine) -> Result<()> {
    js_engine.register_shared_module(
        "shared/keymap",
        "plugins/shared/keymap.ts",
        SHARED_KEYMAP_TS,
    )?;
    js_engine.register_shared_module(
        "shared/layout",
        "plugins/shared/layout.ts",
        SHARED_LAYOUT_TS,
    )?;
    Ok(())
}

pub(super) fn builtin_source(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "builtin.keymap-default" => Some(("plugins/builtin/keymap-default.ts", BUILTIN_KEYMAP_TS)),
        "builtin.preedit-romaji" => Some(("plugins/builtin/preedit-romaji.ts", BUILTIN_PREEDIT_TS)),
        "builtin.segmenter-basic" => {
            Some(("plugins/builtin/segmenter-basic.ts", BUILTIN_SEGMENTER_TS))
        }
        "builtin.converter-basic" => {
            Some(("plugins/builtin/converter-basic.ts", BUILTIN_CONVERTER_TS))
        }
        "builtin.layout-dynamic" => Some(("plugins/builtin/layout-dynamic.ts", BUILTIN_LAYOUT_TS)),
        "builtin.mw-emoji-candidates" => Some((
            "plugins/builtin/mw-emoji-candidates.ts",
            BUILTIN_MW_EMOJI_TS,
        )),
        "builtin.mw-cand-dedup" => Some(("plugins/builtin/mw-cand-dedup.ts", BUILTIN_MW_DEDUP_TS)),
        "builtin.mw-capitalize-en" => {
            Some(("plugins/builtin/mw-capitalize-en.ts", BUILTIN_MW_CAP_EN_TS))
        }
        _ => None,
    }
}

impl KeybayEngine {
    pub(super) fn collect_module_roots(&self) -> Vec<PathBuf> {
        vec![self.modules_dir.clone(), self.config_dir.join("modules")]
    }

    pub(super) fn collect_builtin_catalog(
        &self,
        plugins: &mut Vec<PluginMetadata>,
        seen_ids: &mut HashSet<String>,
    ) {
        let builtin_ids = [
            "builtin.keymap-default",
            "builtin.preedit-romaji",
            "builtin.segmenter-basic",
            "builtin.converter-basic",
            "builtin.layout-dynamic",
            "builtin.mw-emoji-candidates",
            "builtin.mw-cand-dedup",
            "builtin.mw-capitalize-en",
        ];
        for id in builtin_ids {
            if let Some((path_hint, src)) = builtin_source(id) {
                let probe_key = format!("probe:{id}");
                if let Ok(h) = self
                    .js_engine
                    .load_source(probe_key, path_hint, src, "{}".into())
                {
                    seen_ids.insert(h.metadata.id.clone());
                    plugins.push(h.metadata.clone());
                    h.unload();
                }
            }
        }
    }

    pub(super) fn collect_imported_module_catalog(
        &self,
        plugins: &mut Vec<PluginMetadata>,
        seen_ids: &mut HashSet<String>,
    ) {
        for m in discover_modules(&self.collect_module_roots()) {
            let slug = m.record.slug.clone();
            if let Some(lib_path) = m.record.native_library_path {
                match self.load_native_library(&lib_path) {
                    Ok(lib) => {
                        for meta in &lib.manifest.plugins {
                            if seen_ids.insert(meta.id.clone()) {
                                let mut cloned = meta.clone();
                                cloned.module_slug = Some(slug.clone());
                                plugins.push(cloned);
                            }
                        }
                    }
                    Err(e) => {
                        warn!(path = %lib_path.display(), "failed to probe native module: {e}");
                    }
                }
            }
            for file in &m.record.plugin_files {
                self.probe_plugin_file(file, Some(&slug), plugins, seen_ids);
            }
        }
    }

    pub(super) fn collect_external_catalog(
        &self,
        config: &KeybayConfig,
        plugins: &mut Vec<PluginMetadata>,
        seen_ids: &mut HashSet<String>,
    ) {
        let plugin_dirs = self.collect_plugin_dirs(config);
        for dir in &plugin_dirs {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    self.probe_plugin_file(&path, None, plugins, seen_ids);
                }
            }
        }
        // Also discover directory-based plugins (same layout as modules: keybay-plugin.toml / keybay-module.toml + optional [native])
        for m in discover_modules(&plugin_dirs) {
            let slug = m.record.slug.clone();
            if let Some(lib_path) = m.record.native_library_path {
                match self.load_native_library(&lib_path) {
                    Ok(lib) => {
                        for meta in &lib.manifest.plugins {
                            if seen_ids.insert(meta.id.clone()) {
                                let mut cloned = meta.clone();
                                cloned.module_slug = Some(slug.clone());
                                plugins.push(cloned);
                            }
                        }
                    }
                    Err(e) => {
                        warn!(path = %lib_path.display(), "failed to probe native plugin dir: {e}");
                    }
                }
            }
            for file in &m.record.plugin_files {
                self.probe_plugin_file(file, Some(&slug), plugins, seen_ids);
            }
        }
    }

    fn probe_plugin_file(
        &self,
        path: &Path,
        module_slug: Option<&str>,
        plugins: &mut Vec<PluginMetadata>,
        seen_ids: &mut HashSet<String>,
    ) {
        match path.extension().and_then(|e| e.to_str()) {
            Some("ts") | Some("js") | Some("mjs") => {
                let Ok(src) = std::fs::read_to_string(path) else {
                    return;
                };
                let probe_key = format!("probe:{}", path.display());
                match self.js_engine.load_source(
                    probe_key,
                    &path.to_string_lossy(),
                    &src,
                    "{}".into(),
                ) {
                    Ok(h) => {
                        let mut meta = h.metadata.clone();
                        if seen_ids.insert(meta.id.clone()) {
                            if meta.config_schema.plugin_id.is_empty() {
                                meta.config_schema.plugin_id = meta.id.clone();
                            }
                            if let Some(slug) = module_slug {
                                meta.module_slug = Some(slug.to_string());
                            }
                            plugins.push(meta);
                        }
                        h.unload();
                    }
                    Err(e) => {
                        warn!(path = %path.display(), "skipping invalid JS/TS plugin in catalog: {e}");
                    }
                }
            }
            Some("wasm") => match self.wasm_engine.load_component_file(path, "{}".into(), None) {
                Ok(h) => {
                    if seen_ids.insert(h.metadata.id.clone()) {
                        let mut meta = h.metadata.clone();
                        if let Some(slug) = module_slug {
                            meta.module_slug = Some(slug.to_string());
                        }
                        plugins.push(meta);
                    }
                }
                Err(e) => {
                    warn!(path = %path.display(), "skipping invalid Wasm plugin in catalog: {e}");
                }
            },
            _ => {}
        }
    }

    pub(super) fn index_external_native_plugins(
        &self,
        extra_roots: &[PathBuf],
    ) -> HashMap<String, NativeIndexEntry> {
        let mut roots = self.collect_module_roots();
        for r in extra_roots {
            if !roots.contains(r) {
                roots.push(r.clone());
            }
        }
        let mut out = HashMap::new();
        for m in discover_modules(&roots) {
            let Some(lib_path) = m.record.native_library_path else {
                continue;
            };
            match self.load_native_library(&lib_path) {
                Ok(lib) => {
                    for meta in &lib.manifest.plugins {
                        out.entry(meta.id.clone()).or_insert_with(|| NativeIndexEntry {
                            lib_path: lib_path.clone(),
                            lib: lib.clone(),
                            metadata: meta.clone(),
                        });
                    }
                }
                Err(e) => {
                    warn!(path = %lib_path.display(), "failed to index native module: {e}");
                }
            }
        }
        out
    }

    pub(super) fn load_native_library(&self, path: &Path) -> Result<Arc<NativeModuleLibrary>> {
        if let Some(existing) = self
            .native_libs
            .lock()
            .expect("native libs lock")
            .get(path)
            .cloned()
        {
            return Ok(existing);
        }
        let lib = NativeModuleLibrary::load(path)?;
        self.native_libs
            .lock()
            .expect("native libs lock")
            .insert(path.to_path_buf(), lib.clone());
        Ok(lib)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn get_or_instantiate_native(
        &self,
        lib_path: &Path,
        lib: &Arc<NativeModuleLibrary>,
        config: &KeybayConfig,
        instances: &mut HashMap<PathBuf, Arc<NativeModuleInstance>>,
        services: &mut HashMap<String, Arc<NativeModuleInstance>>,
        schemas: &mut Vec<ConfigSchema>,
        effects: &EffectRegistry,
    ) -> Result<Arc<NativeModuleInstance>> {
        if let Some(existing) = instances.get(lib_path) {
            return Ok(existing.clone());
        }

        let mut cfg_map = serde_json::Map::new();
        for meta in &lib.manifest.plugins {
            let user_cfg = config.plugin_json_config(&meta.id);
            let validated = validate_and_fill_defaults(&meta.config_schema, &user_cfg)?;
            cfg_map.insert(meta.id.clone(), validated);
            schemas.push(meta.config_schema.clone());
        }
        let instance = lib.instantiate(&serde_json::Value::Object(cfg_map).to_string())?;
        instances.insert(lib_path.to_path_buf(), instance.clone());

        if let Some(first_id) = lib.manifest.plugins.first().map(|p| p.id.as_str()) {
            let prefix = first_id.split('.').next().unwrap_or(first_id).to_string();
            services.insert(prefix, instance.clone());
        }

        let keep = instance.clone();
        effects.push(format!("native-drop:{}", lib_path.display()), move || {
            let _ = &keep;
        });

        Ok(instance)
    }

    pub(super) fn collect_plugin_dirs(&self, config: &KeybayConfig) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(share_keybay) = self.modules_dir.parent() {
            let share_plugins = share_keybay.join("plugins");
            if share_plugins.exists() {
                dirs.push(share_plugins);
            }
        }
        let local_plugins = self.config_dir.join("plugins");
        if local_plugins.exists() && !dirs.contains(&local_plugins) {
            dirs.push(local_plugins);
        }
        for d in &config.runtime.plugin_dirs {
            let p = expand_tilde_path(d);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
        dirs
    }

    pub(super) fn resolve_and_load_plugin(
        &self,
        spec: &str,
        gen_id: u64,
        config: &KeybayConfig,
        search_dirs: &[PathBuf],
        bridge: &Arc<dyn WasmHostBridge>,
        effects: &EffectRegistry,
    ) -> Result<LoadedPlugin> {
        if let Some((path_hint, src)) = builtin_source(spec) {
            return self.load_js_with_schema(spec, gen_id, path_hint, src, config, effects);
        }

        let resolved_path = self
            .resolve_from_imported_modules(spec)
            .or_else(|| resolve_plugin_path(spec, search_dirs))
            .or_else(|| self.resolve_plugin_by_manifest_id(spec, search_dirs))
            .ok_or_else(|| anyhow!("plugin '{spec}' not found in builtins, imported modules, or plugin_dirs"))?;

        match resolved_path.extension().and_then(|e| e.to_str()) {
            Some("wasm") => {
                let raw_cfg = config.plugin_json_config(spec);
                let handle = self.wasm_engine.load_component_file(
                    &resolved_path,
                    serde_json::to_string(&raw_cfg)?,
                    Some(bridge.clone()),
                )?;
                let validated = validate_and_fill_defaults(
                    &handle.metadata.config_schema,
                    &config.plugin_json_config(&handle.metadata.id),
                )?;
                handle.update_config_json(serde_json::to_string(&validated)?);
                effects.push(format!("wasm-drop:{spec}"), || {});
                Ok(LoadedPlugin::Wasm(handle))
            }
            Some("ts") | Some("js") | Some("mjs") => {
                let src = std::fs::read_to_string(&resolved_path)?;
                self.load_js_with_schema(
                    spec,
                    gen_id,
                    &resolved_path.to_string_lossy(),
                    &src,
                    config,
                    effects,
                )
            }
            other => {
                bail!(
                    "unsupported plugin extension {:?} for {}",
                    other,
                    resolved_path.display()
                )
            }
        }
    }

    fn resolve_from_imported_modules(&self, target_id: &str) -> Option<PathBuf> {
        for m in discover_modules(&self.collect_module_roots()) {
            for path in m.record.plugin_files {
                if self.file_matches_id(&path, target_id) {
                    return Some(path);
                }
            }
        }
        None
    }

    fn file_matches_id(&self, path: &Path, target_id: &str) -> bool {
        if path.file_stem().and_then(|s| s.to_str()) == Some(target_id) {
            return true;
        }
        match path.extension().and_then(|e| e.to_str()) {
            Some("ts") | Some("js") | Some("mjs") => {
                let Ok(src) = std::fs::read_to_string(path) else {
                    return false;
                };
                let probe_key = format!("resolve_probe:{}", path.display());
                if let Ok(h) = self.js_engine.load_source(
                    probe_key,
                    &path.to_string_lossy(),
                    &src,
                    "{}".into(),
                ) {
                    let matched = h.metadata.id == target_id;
                    h.unload();
                    return matched;
                }
            }
            Some("wasm") => {
                if let Ok(h) = self.wasm_engine.load_component_file(path, "{}".into(), None) {
                    return h.metadata.id == target_id;
                }
            }
            _ => {}
        }
        false
    }

    fn load_js_with_schema(
        &self,
        spec: &str,
        gen_id: u64,
        path_hint: &str,
        src: &str,
        config: &KeybayConfig,
        effects: &EffectRegistry,
    ) -> Result<LoadedPlugin> {
        let user_cfg = config.plugin_json_config(spec);
        let module_key = format!("gen{gen_id}:{spec}");
        let handle = self.js_engine.load_source(
            module_key.clone(),
            path_hint,
            src,
            serde_json::to_string(&user_cfg)?,
        )?;
        let validated = validate_and_fill_defaults(&handle.metadata.config_schema, &user_cfg)?;
        let handle = if validated != user_cfg {
            handle.unload();
            self.js_engine.load_source(
                module_key.clone(),
                path_hint,
                src,
                serde_json::to_string(&validated)?,
            )?
        } else {
            handle
        };

        let js_engine = self.js_engine.clone();
        effects.push(format!("js-unmount:{module_key}"), move || {
            let _ = js_engine.unload(&module_key);
        });
        Ok(LoadedPlugin::Js(handle))
    }

    pub(super) fn bind_keymap(
        &self,
        spec: &str,
        js: &HashMap<String, Arc<JsPluginHandle>>,
    ) -> Result<Arc<dyn KeymapSlot>> {
        if let Some(h) = js.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Keymap)?;
            return Ok(h.clone());
        }
        bail!("keymap slot '{spec}' must be a JS/TS plugin")
    }

    pub(super) fn bind_layout(
        &self,
        spec: &str,
        js: &HashMap<String, Arc<JsPluginHandle>>,
    ) -> Result<Arc<dyn LayoutSlot>> {
        if let Some(h) = js.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Layout)?;
            return Ok(h.clone());
        }
        bail!("layout slot '{spec}' must be a JS/TS plugin")
    }

    pub(super) fn bind_middlewares(
        &self,
        config: &KeybayConfig,
        js: &HashMap<String, Arc<JsPluginHandle>>,
    ) -> Result<MiddlewarePipeline> {
        let bind_list = |hook: MiddlewareHook| -> Result<Vec<Arc<dyn MiddlewarePlugin>>> {
            let mut out = Vec::new();
            for spec in config.middlewares.list_for(hook) {
                let Some(h) = js.get(spec) else {
                    bail!("middleware '{spec}' (hook '{}') not loaded", hook.as_str());
                };
                ensure_hooks(&h.metadata, hook)?;
                let wrapped: Arc<dyn MiddlewarePlugin> = Arc::new(SafeMiddlewarePlugin {
                    primary: h.clone(),
                    faulted: std::sync::atomic::AtomicBool::new(false),
                });
                out.push(wrapped);
            }
            Ok(out)
        };
        Ok(MiddlewarePipeline {
            raw_key: bind_list(MiddlewareHook::RawKey)?,
            keymap: bind_list(MiddlewareHook::Keymap)?,
            preedit: bind_list(MiddlewareHook::Preedit)?,
            segmenter: bind_list(MiddlewareHook::Segmenter)?,
            convert_request: bind_list(MiddlewareHook::ConvertRequest)?,
            converter: bind_list(MiddlewareHook::Converter)?,
            layout: bind_list(MiddlewareHook::Layout)?,
        })
    }

    pub(super) fn bind_preedit(
        &self,
        spec: &str,
        js: &HashMap<String, Arc<JsPluginHandle>>,
        wasm: &HashMap<String, Arc<WasmPluginHandle>>,
        native: &HashMap<String, NativeBindingSpec>,
    ) -> Result<Arc<dyn PreeditSlot>> {
        if let Some(n) = native.get(spec) {
            if !plugin_provides(&n.metadata, SlotKind::Preedit) {
                bail!("native plugin '{spec}' does not provide 'preedit'");
            }
            return Ok(Arc::new(DynamicPreeditSlot {
                id: n.metadata.id.clone(),
                instance: n.instance.clone(),
            }));
        }
        if let Some(h) = wasm.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Preedit)?;
            return Ok(Arc::new(h.slot_adapter()));
        }
        if let Some(h) = js.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Preedit)?;
            return Ok(h.clone());
        }
        bail!("preedit slot '{spec}' not loaded")
    }

    pub(super) fn bind_segmenter(
        &self,
        spec: &str,
        js: &HashMap<String, Arc<JsPluginHandle>>,
        wasm: &HashMap<String, Arc<WasmPluginHandle>>,
        native: &HashMap<String, NativeBindingSpec>,
    ) -> Result<Arc<dyn SegmenterSlot>> {
        if let Some(n) = native.get(spec) {
            if !plugin_provides(&n.metadata, SlotKind::Segmenter) {
                bail!("native plugin '{spec}' does not provide 'segmenter'");
            }
            return Ok(Arc::new(DynamicSegmenterSlot {
                id: n.metadata.id.clone(),
                instance: n.instance.clone(),
            }));
        }
        if let Some(h) = wasm.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Segmenter)?;
            return Ok(Arc::new(h.slot_adapter()));
        }
        if let Some(h) = js.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Segmenter)?;
            return Ok(h.clone());
        }
        bail!("segmenter slot '{spec}' not loaded")
    }

    pub(super) fn bind_converter(
        &self,
        spec: &str,
        js: &HashMap<String, Arc<JsPluginHandle>>,
        wasm: &HashMap<String, Arc<WasmPluginHandle>>,
        native: &HashMap<String, NativeBindingSpec>,
    ) -> Result<Arc<dyn ConverterSlot>> {
        if let Some(n) = native.get(spec) {
            if !plugin_provides(&n.metadata, SlotKind::Converter) {
                bail!("native plugin '{spec}' does not provide 'converter'");
            }
            return Ok(Arc::new(DynamicConverterSlot {
                id: n.metadata.id.clone(),
                instance: n.instance.clone(),
            }));
        }
        if let Some(h) = wasm.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Converter)?;
            return Ok(Arc::new(h.slot_adapter()));
        }
        if let Some(h) = js.get(spec) {
            ensure_provides(&h.metadata, SlotKind::Converter)?;
            return Ok(h.clone());
        }
        bail!("converter slot '{spec}' not loaded")
    }

    fn resolve_plugin_by_manifest_id(
        &self,
        target_id: &str,
        search_dirs: &[PathBuf],
    ) -> Option<PathBuf> {
        for dir in search_dirs {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && self.file_matches_id(&path, target_id) {
                    return Some(path);
                }
            }
        }
        for m in discover_modules(search_dirs) {
            for path in m.record.plugin_files {
                if self.file_matches_id(&path, target_id) {
                    return Some(path);
                }
            }
        }
        None
    }
}

fn expand_tilde_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

fn ensure_provides(meta: &PluginMetadata, kind: SlotKind) -> Result<()> {
    if meta.provides.contains(&kind) || (meta.provides.is_empty() && meta.hooks.is_empty()) {
        Ok(())
    } else {
        bail!(
            "plugin '{}' does not declare slot '{}'",
            meta.id,
            kind.as_str()
        )
    }
}

fn ensure_hooks(meta: &PluginMetadata, hook: MiddlewareHook) -> Result<()> {
    if meta.hooks.contains(&hook) || meta.hooks.is_empty() {
        Ok(())
    } else {
        bail!(
            "middleware '{}' does not declare hook '{}'",
            meta.id,
            hook.as_str()
        )
    }
}

fn resolve_plugin_path(spec: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    let direct = PathBuf::from(spec);
    if direct.is_file() {
        return Some(direct);
    }
    let mut candidates = HashSet::new();
    candidates.insert(spec.to_string());
    for ext in ["ts", "js", "mjs", "wasm"] {
        candidates.insert(format!("{spec}.{ext}"));
    }
    for dir in search_dirs {
        for cand in &candidates {
            let p = dir.join(cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}
