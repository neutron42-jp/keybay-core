use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use keybay_host::{
    ControlRequest, ControlResponse, KeybayEngine, default_config_dir, default_control_socket_path,
    default_modules_dir, discover_modules, import_module, remove_module, send_control_request,
};
use keybay_kernel::{Modifiers, RawKeyEvent, RenderSnapshot};

#[derive(Parser)]
#[command(name = "keybayctl", version, about = "Keybay extensible IME core control & test CLI")]
struct Cli {
    #[arg(long, help = "Config directory (defaults to ~/.config/keybay)")]
    config_dir: Option<PathBuf>,

    #[arg(long, help = "Control socket path")]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show live daemon status over control socket (or offline engine if not running)
    Status,
    /// Print all active plugin configSchemas (stacked settings model)
    Schemas,
    /// Print full discovered plugin catalog and active slot assignments
    Catalog,
    /// Trigger hot-reload on the running fcitx5 keybay instance
    Reload,
    /// Import a module from a Git URL or local directory path
    Import {
        /// Git URL (https://..., ssh://..., git@...) or local folder path
        source: String,
        /// Optional local module directory name override
        #[arg(long)]
        name: Option<String>,
    },
    /// List installed external modules
    Modules,
    /// Remove an imported module by name
    Remove {
        /// Module directory name / slug
        name: String,
    },
    /// Invoke a plugin custom action (online via daemon, or offline fallback)
    Action {
        /// Plugin ID (e.g. "mozc.converter")
        plugin_id: String,
        /// Custom action ID declared in plugin configSchema
        action_id: String,
        /// Optional JSON payload
        #[arg(long, default_value = "{}")]
        payload: String,
    },
    /// Simulate a sequence of keystrokes headlessly through all 5 slots
    TestKeys {
        /// Key sequence, e.g. "nihongo<Space><Down><Enter>"
        keys: String,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let cfg_dir = cli.config_dir.unwrap_or_else(default_config_dir);
    let sock_path = cli.socket.unwrap_or_else(default_control_socket_path);

    match cli.command {
        Command::Status => {
            if let Ok(resp) = send_control_request(&sock_path, &ControlRequest::Status) {
                print_resp(resp)?;
            } else {
                let engine = KeybayEngine::new(cfg_dir, None)?;
                println!("{}", serde_json::to_string_pretty(&engine.status())?);
            }
        }
        Command::Schemas => {
            if let Ok(resp) = send_control_request(&sock_path, &ControlRequest::Schemas) {
                print_resp(resp)?;
            } else {
                let engine = KeybayEngine::new(cfg_dir, None)?;
                println!("{}", serde_json::to_string_pretty(&engine.schemas())?);
            }
        }
        Command::Catalog => {
            if let Ok(resp) = send_control_request(&sock_path, &ControlRequest::Catalog) {
                print_resp(resp)?;
            } else {
                let engine = KeybayEngine::new(cfg_dir, None)?;
                println!("{}", serde_json::to_string_pretty(&engine.catalog())?);
            }
        }
        Command::Reload => {
            let resp = send_control_request(&sock_path, &ControlRequest::Reload)
                .with_context(|| format!("failed to connect to {}", sock_path.display()))?;
            print_resp(resp)?;
        }
        Command::Import { source, name } => {
            if let Ok(resp) = send_control_request(
                &sock_path,
                &ControlRequest::ImportModule {
                    source: source.clone(),
                    name: name.clone(),
                },
            ) {
                print_resp(resp)?;
            } else {
                let rec = import_module(&default_modules_dir(), &source, name.as_deref())?;
                println!("{}", serde_json::to_string_pretty(&rec)?);
            }
        }
        Command::Modules => {
            if let Ok(ControlResponse::Ok { data }) =
                send_control_request(&sock_path, &ControlRequest::ListModules)
            {
                println!("{}", serde_json::to_string_pretty(&data)?);
            } else {
                let mods = discover_modules(&[default_modules_dir(), cfg_dir.join("modules")]);
                let records: Vec<_> = mods.into_iter().map(|m| m.record).collect();
                println!("{}", serde_json::to_string_pretty(&records)?);
            }
        }
        Command::Remove { name } => {
            if let Ok(resp) =
                send_control_request(&sock_path, &ControlRequest::RemoveModule { name: name.clone() })
            {
                print_resp(resp)?;
            } else {
                remove_module(&default_modules_dir(), &name)?;
                println!("{}", serde_json::json!({ "removed": name }));
            }
        }
        Command::Action {
            plugin_id,
            action_id,
            payload,
        } => {
            let payload_val: serde_json::Value = serde_json::from_str(&payload)
                .with_context(|| "invalid JSON for --payload")?;
            if let Ok(resp) = send_control_request(
                &sock_path,
                &ControlRequest::CustomAction {
                    plugin_id: plugin_id.clone(),
                    action_id: action_id.clone(),
                    payload: payload_val.clone(),
                },
            ) {
                print_resp(resp)?;
            } else {
                let engine = KeybayEngine::new(cfg_dir, None)?;
                let res = engine.invoke_custom_action(&plugin_id, &action_id, &payload_val)?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
        }
        Command::TestKeys { keys } => {
            let engine = KeybayEngine::new(cfg_dir, None)?;
            engine.create_session(1);
            let parsed = parse_key_sequence(&keys);
            for (idx, kev) in parsed.iter().enumerate() {
                let snap = engine.handle_key(1, kev)?;
                print_step(idx + 1, kev, &snap);
            }
        }
    }
    Ok(())
}

fn print_resp(resp: ControlResponse) -> Result<()> {
    match resp {
        ControlResponse::Ok { data } => {
            println!("{}", serde_json::to_string_pretty(&data)?);
            Ok(())
        }
        ControlResponse::Err { message } => anyhow::bail!("{message}"),
    }
}

fn print_step(step: usize, kev: &RawKeyEvent, snap: &RenderSnapshot) {
    let preedit = snap
        .client_preedit
        .as_ref()
        .or(snap.popup_preedit.as_ref())
        .map(|p| {
            p.spans
                .iter()
                .map(|s| {
                    if s.highlight {
                        format!("[{}]", s.text)
                    } else {
                        s.text.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("|")
        })
        .unwrap_or_default();

    let cands = snap
        .candidates
        .as_ref()
        .map(|c| {
            let items: Vec<String> = c
                .items
                .iter()
                .enumerate()
                .map(|(i, it)| {
                    if c.cursor_index == Some(i) {
                        format!("*{}:{}", i + 1, it.text)
                    } else {
                        format!("{}:{}", i + 1, it.text)
                    }
                })
                .collect();
            format!("{:?} [{}]", c.layout_hint, items.join(" "))
        })
        .unwrap_or_default();

    println!(
        "#{step:02} key=0x{:x}({:?}) consumed={} commit={:?} preedit=\"{}\" aux_up={:?} cands={}",
        kev.keysym, kev.utf8, snap.consumed, snap.commit_text, preedit, snap.aux_up, cands
    );
}

fn parse_key_sequence(input: &str) -> Vec<RawKeyEvent> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();
    let mut ts = 100u64;
    while let Some(c) = chars.next() {
        ts += 20;
        if c == '<' {
            let mut token = String::new();
            for nc in chars.by_ref() {
                if nc == '>' {
                    break;
                }
                token.push(nc);
            }
            out.push(token_to_key(&token, ts));
        } else {
            out.push(RawKeyEvent {
                keysym: c as u32,
                keycode: 0,
                modifiers: Modifiers::default(),
                is_release: false,
                is_repeat: false,
                timestamp_ms: ts,
                utf8: c.to_string(),
            });
        }
    }
    out
}

fn token_to_key(tok: &str, ts: u64) -> RawKeyEvent {
    let mut shift = false;
    let mut ctrl = false;
    let mut name = tok;
    while let Some((prefix, rest)) = name.split_once('+') {
        match prefix.to_ascii_lowercase().as_str() {
            "s" | "shift" => shift = true,
            "c" | "ctrl" => ctrl = true,
            _ => {}
        }
        name = rest;
    }
    let (keysym, utf8) = match name.to_ascii_lowercase().as_str() {
        "space" => (0x0020, " ".to_string()),
        "enter" | "return" => (0xff0d, String::new()),
        "esc" | "escape" => (0xff1b, String::new()),
        "bs" | "backspace" => (0xff08, String::new()),
        "del" | "delete" => (0xffff, String::new()),
        "tab" => (0xff09, String::new()),
        "left" => (0xff51, String::new()),
        "up" => (0xff52, String::new()),
        "right" => (0xff53, String::new()),
        "down" => (0xff54, String::new()),
        "pageup" | "page_up" => (0xff55, String::new()),
        "pagedown" | "page_down" => (0xff56, String::new()),
        "home" => (0xff50, String::new()),
        "end" => (0xff57, String::new()),
        "henkan" => (0xff23, String::new()),
        "muhenkan" => (0xff22, String::new()),
        "zenkaku" | "zenkaku_hankaku" => (0xff2a, String::new()),
        "f6" => (0xffc3, String::new()),
        "f7" => (0xffc4, String::new()),
        "f8" => (0xffc5, String::new()),
        "f9" => (0xffc6, String::new()),
        "f10" => (0xffc7, String::new()),
        "shift_l" => (0xffe1, String::new()),
        other if other.chars().count() == 1 => {
            let ch = other.chars().next().unwrap();
            (ch as u32, ch.to_string())
        }
        _ => (0, String::new()),
    };
    RawKeyEvent {
        keysym,
        keycode: 0,
        modifiers: Modifiers {
            shift,
            ctrl,
            alt: false,
            super_key: false,
        },
        is_release: false,
        is_repeat: false,
        timestamp_ms: ts,
        utf8,
    }
}
