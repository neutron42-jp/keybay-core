use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModuleNativeSpec {
    #[serde(default = "default_cargo_manifest")]
    pub cargo_manifest: String,
    pub library_name: String,
}

fn default_cargo_manifest() -> String {
    "Cargo.toml".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KeybayModuleManifest {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub plugins: Vec<String>,
    #[serde(default)]
    pub native: Option<ModuleNativeSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedModuleRecord {
    pub slug: String,
    pub source: String,
    pub install_dir: PathBuf,
    pub manifest: Option<KeybayModuleManifest>,
    pub native_library_path: Option<PathBuf>,
    pub plugin_files: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct DiscoveredExternalModule {
    pub record: ImportedModuleRecord,
}

pub fn default_modules_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("keybay/modules");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(".local/share/keybay/modules");
    }
    PathBuf::from("/tmp/keybay-modules")
}

/// Imports a Keybay module from a Git URL or local folder path (git repo or plain folder).
/// Builds native `keybay_module_v1` crates when `[native]` is present in `keybay-module.toml`.
pub fn import_module(
    modules_dir: &Path,
    source: &str,
    name_override: Option<&str>,
) -> Result<ImportedModuleRecord> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        bail!("module source cannot be empty");
    }

    fs::create_dir_all(modules_dir)
        .with_context(|| format!("failed to create {}", modules_dir.display()))?;

    let local_candidate = expand_tilde(trimmed);
    let is_local = !looks_like_remote_url(trimmed) && local_candidate.exists();
    let slug = sanitize_slug(
        name_override
            .map(str::to_string)
            .unwrap_or_else(|| derive_slug(trimmed)),
    );
    let dest_dir = modules_dir.join(&slug);

    if is_local {
        let canon = fs::canonicalize(&local_candidate)
            .with_context(|| format!("invalid path: {}", local_candidate.display()))?;
        if canon.join(".git").exists() && has_git_commits(&canon) {
            clone_or_update_git(&canon.to_string_lossy(), &dest_dir)?;
        } else {
            replace_dir_copy(&canon, &dest_dir)?;
        }
    } else if looks_like_remote_url(trimmed) || trimmed.starts_with("file://") {
        clone_or_update_git(trimmed, &dest_dir)?;
    } else {
        bail!("module path does not exist and is not a recognized Git URL: {trimmed}");
    }

    let mut manifest = read_module_manifest(&dest_dir)?;
    let native_library_path = if let Some(ref mut m) = manifest
        && let Some(ref native) = m.native
    {
        Some(build_native_module(&dest_dir, native)?)
    } else {
        None
    };

    let plugin_files = collect_module_plugin_files(&dest_dir, manifest.as_ref());
    if native_library_path.is_none() && plugin_files.is_empty() {
        bail!(
            "imported module '{}' contains neither keybay-module.toml [native] nor .ts/.js/.wasm plugins",
            dest_dir.display()
        );
    }

    let record = ImportedModuleRecord {
        slug,
        source: trimmed.to_string(),
        install_dir: dest_dir.clone(),
        manifest,
        native_library_path,
        plugin_files,
    };

    let meta_path = dest_dir.join(".keybay-import.json");
    fs::write(&meta_path, serde_json::to_string_pretty(&record)?)
        .with_context(|| format!("failed to write {}", meta_path.display()))?;

    Ok(record)
}

pub fn remove_module(modules_dir: &Path, slug: &str) -> Result<()> {
    let clean = sanitize_slug(slug.to_string());
    let target = modules_dir.join(&clean);
    if !target.exists() {
        bail!("module '{clean}' is not installed in {}", modules_dir.display());
    }
    fs::remove_dir_all(&target)
        .with_context(|| format!("failed to remove {}", target.display()))?;
    Ok(())
}

pub fn discover_modules(module_roots: &[PathBuf]) -> Vec<DiscoveredExternalModule> {
    let mut out = Vec::new();
    for root in module_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();

        for dir in dirs {
            let meta_path = dir.join(".keybay-import.json");
            if meta_path.is_file()
                && let Ok(raw) = fs::read_to_string(&meta_path)
                && let Ok(mut rec) = serde_json::from_str::<ImportedModuleRecord>(&raw)
            {
                rec.install_dir = dir.clone();
                if let Ok(m) = read_module_manifest(&dir)
                    && m.is_some()
                {
                    rec.manifest = m;
                }
                rec.plugin_files = collect_module_plugin_files(&dir, rec.manifest.as_ref());
                if let Some(native) = rec.manifest.as_ref().and_then(|m| m.native.as_ref()) {
                    let lib = expected_library_path(&dir, native);
                    if lib.is_file() {
                        rec.native_library_path = Some(lib);
                    }
                }
                out.push(DiscoveredExternalModule { record: rec });
                continue;
            }

            // Support manually dropped module directories containing keybay-module.toml or plugins
            if let Ok(manifest) = read_module_manifest(&dir) {
                let native_lib = manifest
                    .as_ref()
                    .and_then(|m| m.native.as_ref())
                    .map(|n| expected_library_path(&dir, n))
                    .filter(|p| p.is_file());
                let plugin_files = collect_module_plugin_files(&dir, manifest.as_ref());
                if native_lib.is_some() || !plugin_files.is_empty() {
                    let slug = dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("module")
                        .to_string();
                    out.push(DiscoveredExternalModule {
                        record: ImportedModuleRecord {
                            slug,
                            source: dir.to_string_lossy().into_owned(),
                            install_dir: dir,
                            manifest,
                            native_library_path: native_lib,
                            plugin_files,
                        },
                    });
                }
            } else {
                warn!(path = %dir.display(), "skipping unreadable module directory");
            }
        }
    }
    out
}

fn read_module_manifest(dir: &Path) -> Result<Option<KeybayModuleManifest>> {
    let manifest_path = ["keybay-module.toml", "keybay-plugin.toml"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file());
    let Some(manifest_path) = manifest_path else {
        return Ok(None);
    };
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("failed to read {}", manifest_path.display()))?;
    let parsed: KeybayModuleManifest = toml::from_str(&raw)
        .with_context(|| format!("invalid {}", manifest_path.display()))?;
    Ok(Some(parsed))
}

fn expected_library_path(dir: &Path, native: &ModuleNativeSpec) -> PathBuf {
    let manifest_dir = dir
        .join(&native.cargo_manifest)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| dir.to_path_buf());
    manifest_dir
        .join("target/release")
        .join(format!("lib{}.so", native.library_name))
}

fn build_native_module(dir: &Path, native: &ModuleNativeSpec) -> Result<PathBuf> {
    let manifest_path = dir.join(&native.cargo_manifest);
    if !manifest_path.is_file() {
        bail!(
            "native cargo_manifest not found: {}",
            manifest_path.display()
        );
    }
    let output = Command::new("cargo")
        .arg("build")
        .arg("--release")
        .arg("--manifest-path")
        .arg(&manifest_path)
        .output()
        .context("failed to execute `cargo build --release` for native module")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("cargo build --release failed for module:\n{stderr}");
    }

    let so_path = expected_library_path(dir, native);
    if !so_path.is_file() {
        bail!(
            "expected native library {} was not produced",
            so_path.display()
        );
    }
    Ok(so_path)
}

fn collect_module_plugin_files(dir: &Path, manifest: Option<&KeybayModuleManifest>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(m) = manifest
        && !m.plugins.is_empty()
    {
        for rel in &m.plugins {
            let p = dir.join(rel);
            if p.is_file() {
                files.push(p);
            }
        }
        return files;
    }

    for candidate_dir in [dir.to_path_buf(), dir.join("plugins")] {
        let Ok(entries) = fs::read_dir(&candidate_dir) else {
            continue;
        };
        let mut sub: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && matches!(
                        p.extension().and_then(|e| e.to_str()),
                        Some("ts") | Some("js") | Some("mjs") | Some("wasm")
                    )
            })
            .collect();
        sub.sort();
        files.extend(sub);
    }
    files
}

fn clone_or_update_git(url_or_path: &str, dest_dir: &Path) -> Result<()> {
    if dest_dir.join(".git").exists() {
        let set_url = Command::new("git")
            .args(["-C", &dest_dir.to_string_lossy(), "remote", "set-url", "origin", url_or_path])
            .output();
        if matches!(set_url, Ok(o) if o.status.success()) {
            let pull = Command::new("git")
                .args(["-C", &dest_dir.to_string_lossy(), "pull", "--ff-only"])
                .output()
                .context("failed to execute git pull")?;
            if pull.status.success() {
                return Ok(());
            }
        }
        let _ = fs::remove_dir_all(dest_dir);
    } else if dest_dir.exists() {
        fs::remove_dir_all(dest_dir)?;
    }

    let out = Command::new("git")
        .args(["clone", "--depth", "1", url_or_path, &dest_dir.to_string_lossy()])
        .output()
        .context("failed to execute git clone")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("git clone '{url_or_path}' failed:\n{stderr}");
    }
    Ok(())
}

fn has_git_commits(repo_dir: &Path) -> bool {
    Command::new("git")
        .args(["-C", &repo_dir.to_string_lossy(), "rev-parse", "--verify", "HEAD"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn replace_dir_copy(src: &Path, dst: &Path) -> Result<()> {
    if dst.exists() {
        fs::remove_dir_all(dst)?;
    }
    copy_dir_filtered(src, dst)
}

fn copy_dir_filtered(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), "target" | ".git" | "__pycache__" | "build") {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        if src_path.is_dir() {
            copy_dir_filtered(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn looks_like_remote_url(s: &str) -> bool {
    s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("ssh://")
        || s.starts_with("git://")
        || s.starts_with("git@")
        || s.ends_with(".git")
}

fn expand_tilde(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(s)
}

fn derive_slug(source: &str) -> String {
    let stripped = source.trim_end_matches('/').trim_end_matches(".git");
    let last = stripped
        .rsplit(['/', ':'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("module");
    last.strip_prefix("keybay-")
        .or_else(|| last.strip_prefix("keybay_"))
        .unwrap_or(last)
        .to_string()
}

fn sanitize_slug(raw: String) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "module".into()
    } else {
        cleaned
    }
}
