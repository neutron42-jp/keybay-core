# Keybay Core

An extensible Japanese IME kernel for `fcitx5` combining **Cordis** reversible effects, capability seams, and single-snapshot projection with a thin fixed native bridge and hot-swappable slots (`Keymap`, `Preedit`, `Segmenter`, `Converter`, `Layout`).

External backends (**Mozc**, **Hazkey + Zenzai**, custom JS/TS/Wasm/native modules) live in separate repositories and can be imported directly from a **Git URL** or **local Git folder**.

See [docs/architecture.md](docs/architecture.md) for the design specification.

## Workspace Layout

- `crates/keybay-kernel` — Core 5-slot traits, `SessionState` / `Intent` pipeline, `EffectRegistry`, and TOML/JSON schema validation
- `crates/keybay-js` — QuickJS (`rquickjs`) + `oxc` TypeScript runtime with shared ESM utilities (`keybay/shared/*`) and timeout isolation
- `crates/keybay-wasm` — Wasmtime Component Model (WIT) host with Epoch async wakeup and trap isolation
- `crates/keybay-host` — Multi-generation `KeybayEngine`, C ABI v1 native module loader, Git module importer, `inotify` watcher, JSONL logger, and control IPC
- `crates/keybay-ffi` — C ABI (`libkeybay_core.a`) consumed by `fcitx5-keybay`
- `crates/keybay-cli` — `keybayctl` CLI (`status`, `catalog`, `schemas`, `reload`, `import`, `modules`, `remove`, `test-keys`)
- `fcitx5-keybay` — Thin C++20 `fcitx5` addon (`keybay.so`)
- `keybay-settings` — GTK4 + `libadwaita` tabbed settings UI (`keybay-settings`) with Git module import
- `plugins/` — Built-in fallback TypeScript plugins (`builtin/`) and shared JS/TS helpers (`shared/`)
- `examples/` — Minimal standalone configuration preset (`default.config.toml`)
- `wit/` & `types/` — WIT & TypeScript SDK contracts (`keybay.wit`, `keybay.d.ts`)

## Build & Test

```bash
# Run core + runtime + Git import tests
cargo test --workspace

# Build fcitx5 addon (keybay.so) & install
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build -j"$(nproc)"
sudo cmake --install build
fcitx5-remote -e && fcitx5 -d
```

## Importing Modules (Git URL or Local Path)

```bash
# Import official external modules via GitHub or local Git folders
keybayctl import https://github.com/neutron42-jp/keybay-mozc.git
keybayctl import https://github.com/neutron42-jp/keybay-hazkey.git
```

Or open `keybay-settings` (`General -> Modules (Git Import)`) to import, update, or remove modules from a Git URL or local folder.
