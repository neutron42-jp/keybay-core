use std::sync::Weak;

use anyhow::{Result, anyhow, bail};
use keybay_js::JsHostBridge;
use keybay_kernel::{
    Candidate, ConvertRequest, ConverterSlot, PreeditBuffer, PreeditOp, PreeditSlot, SegmenterSlot,
};
use keybay_wasm::WasmHostBridge;
use serde::Deserialize;
use tracing::{error, info, warn};

use super::KeybayEngine;

pub(super) struct HostBridgeImpl {
    pub(super) engine: Weak<KeybayEngine>,
}

impl WasmHostBridge for HostBridgeImpl {
    fn log(&self, plugin_id: &str, level: &str, message: &str) {
        log_plugin_message(plugin_id, level, message);
    }

    fn native_call(
        &self,
        _plugin_id: &str,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>> {
        let engine = self
            .engine
            .upgrade()
            .ok_or_else(|| anyhow!("keybay engine dropped"))?;
        if let Some(active_gen) = engine.generation.read().expect("gen lock poisoned").as_ref()
            && let Some(inst) = active_gen.native_services.get(service)
        {
            let payload_str = std::str::from_utf8(payload).unwrap_or("{}");
            let req = serde_json::json!({ "method": method, "payload": payload_str });
            return Ok(inst.call(service, "native_invoke", &req.to_string())?.into_bytes());
        }
        engine.native_registry.call_bytes(service, method, payload)
    }

    fn emit_async_candidates(
        &self,
        _plugin_id: &str,
        epoch: u64,
        segment_idx: usize,
        candidates: Vec<Candidate>,
        replace: bool,
    ) -> Result<()> {
        let engine = self
            .engine
            .upgrade()
            .ok_or_else(|| anyhow!("keybay engine dropped"))?;
        engine.broadcast_async_candidates(epoch, segment_idx, candidates, replace);
        Ok(())
    }
}

impl JsHostBridge for HostBridgeImpl {
    fn log(&self, plugin_id: &str, level: &str, message: &str) {
        log_plugin_message(plugin_id, level, message);
    }

    fn wasm_call(
        &self,
        _plugin_id: &str,
        module_id: &str,
        op: &str,
        payload_json: &str,
    ) -> Result<String> {
        let engine = self
            .engine
            .upgrade()
            .ok_or_else(|| anyhow!("keybay engine dropped"))?;
        let gen_opt = engine.generation.read().expect("gen lock poisoned").clone();
        let active_gen = gen_opt.ok_or_else(|| anyhow!("no active generation"))?;
        let wasm = active_gen
            .wasm_plugins
            .get(module_id)
            .ok_or_else(|| anyhow!("wasm module '{module_id}' not loaded"))?
            .clone();
        let adapter = wasm.slot_adapter();
        match op {
            "applyEdit" => {
                #[derive(Deserialize)]
                struct Args {
                    state: PreeditBuffer,
                    op: PreeditOp,
                }
                let args: Args = serde_json::from_str(payload_json)?;
                Ok(serde_json::to_string(&adapter.apply_edit(&args.state, args.op)?)?)
            }
            "segment" => {
                #[derive(Deserialize)]
                struct Args {
                    text: String,
                    cursor_byte: usize,
                    locked_splits: Vec<usize>,
                }
                let args: Args = serde_json::from_str(payload_json)?;
                Ok(serde_json::to_string(&adapter.segment(
                    &args.text,
                    args.cursor_byte,
                    &args.locked_splits,
                )?)?)
            }
            "convert" => {
                let req: ConvertRequest = serde_json::from_str(payload_json)?;
                Ok(serde_json::to_string(&adapter.convert(&req)?)?)
            }
            other => bail!("unknown wasmCall op '{other}'"),
        }
    }

    fn native_call(
        &self,
        _plugin_id: &str,
        service: &str,
        method: &str,
        payload_json: &str,
    ) -> Result<String> {
        let engine = self
            .engine
            .upgrade()
            .ok_or_else(|| anyhow!("keybay engine dropped"))?;
        if let Some(active_gen) = engine.generation.read().expect("gen lock poisoned").as_ref()
            && let Some(inst) = active_gen.native_services.get(service)
        {
            let req = serde_json::json!({ "method": method, "payload": payload_json });
            return inst.call(service, "native_invoke", &req.to_string());
        }
        engine
            .native_registry
            .call_json(service, method, payload_json)
    }
}

fn log_plugin_message(plugin_id: &str, level: &str, message: &str) {
    match level {
        "trace" => tracing::trace!(plugin = %plugin_id, "{message}"),
        "debug" => tracing::debug!(plugin = %plugin_id, "{message}"),
        "warn" => warn!(plugin = %plugin_id, "{message}"),
        "error" => error!(plugin = %plugin_id, "{message}"),
        _ => info!(plugin = %plugin_id, "{message}"),
    }
}
