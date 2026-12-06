use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::state::InputMode;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfigFieldKind {
    Toggle {
        default: bool,
    },
    IntRange {
        min: i64,
        max: i64,
        step: i64,
        default: i64,
    },
    FloatRange {
        min: f64,
        max: f64,
        step: f64,
        default: f64,
    },
    Select {
        options: Vec<SelectOption>,
        default: String,
    },
    Text {
        default: String,
    },
    FilePath {
        default: String,
    },
    Keybind {
        default: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigField {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub spec: ConfigFieldKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigSchema {
    pub plugin_id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub fields: Vec<ConfigField>,
    #[serde(default)]
    pub custom_actions: Vec<CustomAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotsConfig {
    #[serde(default = "default_keymap")]
    pub keymap: String,
    #[serde(default = "default_preedit")]
    pub preedit: String,
    #[serde(default = "default_segmenter")]
    pub segmenter: String,
    #[serde(default = "default_converter")]
    pub converter: String,
    #[serde(default = "default_layout")]
    pub layout: String,
}

fn default_keymap() -> String {
    "builtin.keymap-default".to_string()
}
fn default_preedit() -> String {
    "builtin.preedit-romaji".to_string()
}
fn default_segmenter() -> String {
    "builtin.segmenter-basic".to_string()
}
fn default_converter() -> String {
    "builtin.converter-basic".to_string()
}
fn default_layout() -> String {
    "builtin.layout-dynamic".to_string()
}

impl Default for SlotsConfig {
    fn default() -> Self {
        Self {
            keymap: default_keymap(),
            preedit: default_preedit(),
            segmenter: default_segmenter(),
            converter: default_converter(),
            layout: default_layout(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitialImeState {
    #[default]
    ImeOn,
    Direct,
}

impl InitialImeState {
    pub fn to_input_mode(self) -> InputMode {
        match self {
            Self::ImeOn => InputMode::Hiragana,
            Self::Direct => InputMode::Direct,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfig {
    #[serde(default)]
    pub initial_ime_state: InitialImeState,
    #[serde(default)]
    pub log_session_jsonl: bool,
    #[serde(default = "default_wasm_timeout_ms")]
    pub wasm_timeout_ms: u64,
    #[serde(default = "default_async_workers")]
    pub async_workers: usize,
    #[serde(default)]
    pub plugin_dirs: Vec<String>,
}

fn default_wasm_timeout_ms() -> u64 {
    50
}
fn default_async_workers() -> usize {
    2
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            initial_ime_state: InitialImeState::ImeOn,
            log_session_jsonl: false,
            wasm_timeout_ms: default_wasm_timeout_ms(),
            async_workers: default_async_workers(),
            plugin_dirs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeybayConfig {
    #[serde(default)]
    pub slots: SlotsConfig,
    #[serde(default)]
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub plugins: BTreeMap<String, toml::Table>,
}

impl KeybayConfig {
    pub fn parse_toml(src: &str) -> Result<Self> {
        Ok(toml::from_str(src)?)
    }

    pub fn plugin_json_config(&self, plugin_id: &str) -> serde_json::Value {
        match self.plugins.get(plugin_id) {
            Some(table) => serde_json::to_value(table).unwrap_or(serde_json::Value::Object(Default::default())),
            None => serde_json::Value::Object(Default::default()),
        }
    }
}

/// Validates user config values against a plugin's ConfigSchema and fills missing
/// keys with schema defaults.
pub fn validate_and_fill_defaults(
    schema: &ConfigSchema,
    user_value: &serde_json::Value,
) -> Result<serde_json::Value> {
    let mut out = serde_json::Map::new();
    let user_obj = match user_value {
        serde_json::Value::Object(map) => Some(map),
        serde_json::Value::Null => None,
        _ => bail!("plugin '{}' config must be a table/object", schema.plugin_id),
    };

    for field in &schema.fields {
        let provided = user_obj.and_then(|m| m.get(&field.key));
        let resolved = match &field.spec {
            ConfigFieldKind::Toggle { default } => match provided {
                Some(serde_json::Value::Bool(b)) => serde_json::Value::Bool(*b),
                Some(_) => bail!("field '{}' expects boolean", field.key),
                None => serde_json::Value::Bool(*default),
            },
            ConfigFieldKind::IntRange {
                min, max, default, ..
            } => match provided {
                Some(v) => {
                    let n = v
                        .as_i64()
                        .ok_or_else(|| anyhow::anyhow!("field '{}' expects integer", field.key))?;
                    if n < *min || n > *max {
                        bail!("field '{}' value {} out of range [{}..={}]", field.key, n, min, max);
                    }
                    serde_json::Value::Number(n.into())
                }
                None => serde_json::Value::Number((*default).into()),
            },
            ConfigFieldKind::FloatRange {
                min, max, default, ..
            } => match provided {
                Some(v) => {
                    let n = v
                        .as_f64()
                        .ok_or_else(|| anyhow::anyhow!("field '{}' expects float", field.key))?;
                    if n < *min || n > *max {
                        bail!("field '{}' value {} out of range [{}..={}]", field.key, n, min, max);
                    }
                    serde_json::json!(n)
                }
                None => serde_json::json!(default),
            },
            ConfigFieldKind::Select { options, default } => match provided {
                Some(serde_json::Value::String(s)) => {
                    if !options.iter().any(|opt| &opt.value == s) {
                        bail!("field '{}' invalid option '{}'", field.key, s);
                    }
                    serde_json::Value::String(s.clone())
                }
                Some(_) => bail!("field '{}' expects string", field.key),
                None => serde_json::Value::String(default.clone()),
            },
            ConfigFieldKind::Text { default }
            | ConfigFieldKind::FilePath { default }
            | ConfigFieldKind::Keybind { default } => match provided {
                Some(serde_json::Value::String(s)) => serde_json::Value::String(s.clone()),
                Some(_) => bail!("field '{}' expects string", field.key),
                None => serde_json::Value::String(default.clone()),
            },
        };
        out.insert(field.key.clone(), resolved);
    }

    // Preserve extra user-provided keys that are not explicitly listed in schema.
    if let Some(map) = user_obj {
        for (k, v) in map {
            if !out.contains_key(k) {
                out.insert(k.clone(), v.clone());
            }
        }
    }

    Ok(serde_json::Value::Object(out))
}
