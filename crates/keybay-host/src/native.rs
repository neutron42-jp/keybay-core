use std::collections::HashMap;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Result, bail};

/// Native host service abstraction used by JS/Wasm plugins and future Phase 2
/// modules (`mozc_server`, `hazkey-server`, local llama.cpp, etc.).
pub trait NativeService: Send + Sync {
    fn id(&self) -> &str;
    fn invoke(&self, method: &str, payload: &[u8]) -> Result<Vec<u8>>;
    fn shutdown(&self) {}
}

#[derive(Debug, Clone)]
pub enum UnixSocketEndpoint {
    Path(PathBuf),
    Abstract(Vec<u8>),
}

/// Connects to either a filesystem Unix domain socket (e.g., hazkey-server) or a
/// Linux abstract namespace socket (e.g., mozc_server).
pub fn connect_unix_socket(endpoint: &UnixSocketEndpoint, timeout: Duration) -> Result<UnixStream> {
    let stream = match endpoint {
        UnixSocketEndpoint::Path(path) => UnixStream::connect(path)?,
        UnixSocketEndpoint::Abstract(name) => {
            let addr = SocketAddr::from_abstract_name(name)?;
            UnixStream::connect_addr(&addr)?
        }
    };
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

#[derive(Default)]
pub struct NativeServiceRegistry {
    services: RwLock<HashMap<String, Arc<dyn NativeService>>>,
}

impl NativeServiceRegistry {
    pub fn new() -> Self {
        let reg = Self::default();
        reg.register(Arc::new(HostInfoService));
        reg
    }

    pub fn register(&self, service: Arc<dyn NativeService>) {
        let mut guard = self.services.write().expect("native registry poisoned");
        guard.insert(service.id().to_string(), service);
    }

    pub fn call_bytes(&self, service_id: &str, method: &str, payload: &[u8]) -> Result<Vec<u8>> {
        let svc = {
            let guard = self.services.read().expect("native registry poisoned");
            guard.get(service_id).cloned()
        };
        match svc {
            Some(s) => s.invoke(method, payload),
            None => bail!("native service '{service_id}' is not registered"),
        }
    }

    pub fn call_json(&self, service_id: &str, method: &str, payload_json: &str) -> Result<String> {
        let out = self.call_bytes(service_id, method, payload_json.as_bytes())?;
        Ok(String::from_utf8(out)?)
    }

    pub fn list_ids(&self) -> Vec<String> {
        let guard = self.services.read().expect("native registry poisoned");
        let mut ids: Vec<String> = guard.keys().cloned().collect();
        ids.sort();
        ids
    }

    pub fn shutdown_all(&self) {
        let guard = self.services.read().expect("native registry poisoned");
        for svc in guard.values() {
            svc.shutdown();
        }
    }
}

struct HostInfoService;

impl NativeService for HostInfoService {
    fn id(&self) -> &str {
        "host.info"
    }

    fn invoke(&self, method: &str, _payload: &[u8]) -> Result<Vec<u8>> {
        match method {
            "ping" => Ok(br#"{"ok":true,"core":"keybay"}"#.to_vec()),
            "version" => Ok(br#"{"version":"0.1.0"}"#.to_vec()),
            other => bail!("unknown host.info method '{other}'"),
        }
    }
}
