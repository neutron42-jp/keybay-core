use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tracing::{info, warn};

use crate::engine::{EngineStatus, KeybayEngine, PluginCatalog};
use keybay_kernel::ConfigSchema;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ControlRequest {
    Status,
    Schemas,
    Catalog,
    Reload,
    ImportModule {
        source: String,
        #[serde(default)]
        name: Option<String>,
    },
    ListModules,
    RemoveModule {
        name: String,
    },
    CustomAction {
        plugin_id: String,
        action_id: String,
        #[serde(default)]
        payload: serde_json::Value,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ControlResponse {
    Ok { data: serde_json::Value },
    Err { message: String },
}

pub fn default_control_socket_path() -> PathBuf {
    let uid = unsafe { libc::getuid() };
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        return PathBuf::from(runtime_dir).join(format!("keybay.{uid}.sock"));
    }
    PathBuf::from(format!("/tmp/keybay.{uid}.sock"))
}

pub fn start_control_server(engine: &Arc<KeybayEngine>, socket_path: PathBuf) -> Result<()> {
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
    if let Some(parent) = socket_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let handle = engine.tokio_handle();
    let engine_weak = Arc::downgrade(engine);
    let path_for_log = socket_path.clone();

    handle.spawn(async move {
        let listener = match UnixListener::bind(&socket_path) {
            Ok(l) => l,
            Err(e) => {
                warn!(path = %path_for_log.display(), "failed to bind control socket: {e}");
                return;
            }
        };
        info!(path = %path_for_log.display(), "keybay control socket listening");

        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let Some(engine) = engine_weak.upgrade() else {
                break;
            };
            tokio::spawn(async move {
                let _ = handle_client(engine, stream).await;
            });
        }
    });

    Ok(())
}

async fn handle_client(engine: Arc<KeybayEngine>, stream: UnixStream) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<ControlRequest>(&line) {
            Ok(ControlRequest::Status) => {
                let st: EngineStatus = engine.status();
                ControlResponse::Ok {
                    data: serde_json::to_value(st)?,
                }
            }
            Ok(ControlRequest::Schemas) => {
                let schemas: Vec<ConfigSchema> = engine.schemas();
                ControlResponse::Ok {
                    data: serde_json::to_value(schemas)?,
                }
            }
            Ok(ControlRequest::Catalog) => {
                let cat: PluginCatalog = engine.catalog();
                ControlResponse::Ok {
                    data: serde_json::to_value(cat)?,
                }
            }
            Ok(ControlRequest::Reload) => match engine.reload_from_disk() {
                Ok(()) => ControlResponse::Ok {
                    data: serde_json::json!({ "reloaded": true }),
                },
                Err(e) => ControlResponse::Err {
                    message: e.to_string(),
                },
            },
            Ok(ControlRequest::ImportModule { source, name }) => {
                match engine.import_module(&source, name.as_deref()) {
                    Ok(rec) => ControlResponse::Ok {
                        data: serde_json::to_value(rec)?,
                    },
                    Err(e) => ControlResponse::Err {
                        message: e.to_string(),
                    },
                }
            }
            Ok(ControlRequest::ListModules) => ControlResponse::Ok {
                data: serde_json::to_value(engine.list_imported_modules())?,
            },
            Ok(ControlRequest::RemoveModule { name }) => match engine.remove_module(&name) {
                Ok(()) => ControlResponse::Ok {
                    data: serde_json::json!({ "removed": name }),
                },
                Err(e) => ControlResponse::Err {
                    message: e.to_string(),
                },
            },
            Ok(ControlRequest::CustomAction {
                plugin_id,
                action_id,
                payload,
            }) => match engine.invoke_custom_action(&plugin_id, &action_id, &payload) {
                Ok(data) => ControlResponse::Ok { data },
                Err(e) => ControlResponse::Err {
                    message: e.to_string(),
                },
            },
            Err(e) => ControlResponse::Err {
                message: format!("invalid request: {e}"),
            },
        };
        let encoded = serde_json::to_string(&resp)? + "\n";
        writer.write_all(encoded.as_bytes()).await?;
    }
    Ok(())
}

pub fn send_control_request(socket_path: &std::path::Path, req: &ControlRequest) -> Result<ControlResponse> {
    use std::io::{BufRead, BufReader, Write};
    let mut stream = std::os::unix::net::UnixStream::connect(socket_path)?;
    let line = serde_json::to_string(req)? + "\n";
    stream.write_all(line.as_bytes())?;
    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line)?;
    Ok(serde_json::from_str(&resp_line)?)
}
