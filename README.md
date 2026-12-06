<img src="assets/icons/keybay.svg" width="84" align="right" alt="Keybay logo" />

# Keybay Core

**Stackable 5-slot Japanese IME framework for `fcitx5`**

Keybay splits Japanese input into five independent, hot-swappable slots — **Keymap**, **Preedit**, **Segmenter**, **Converter**, and **Layout** — so you can mix and stack engines across **Mozc**, **Hazkey + Zenzai**, **Meltype**, or custom TypeScript / WebAssembly / native modules without restarting `fcitx5`.

See [docs/architecture.md](docs/architecture.md) for the kernel & runtime design specification.

---

## Architecture: 5 Stackable Slots

Every active IME pipeline stacks one plugin per slot:

```
KeyEvent ─▶ [ Keymap ] ─▶ [ Preedit ] ─▶ [ Segmenter ] ─▶ [ Converter ] ─▶ [ Layout ]
             keybinds      romaji/kana    clause split      candidates      popup / AUX
```

Because each stage talks through Keybay's kernel contracts (`SessionState`, `Intent`, single-snapshot UI projection, and reversible effects), **chimera setups work natively**: for example, stacking `meltype.preedit` (auto EN/JP + AZIK/custom romaji) with `hazkey.converter` or `mozc.converter`, and `mozc.layout` or `layout.dynamic`.

| Slot | Built-in Fallback | Role |
|---|---|---|
| **Keymap** | `builtin.keymap-default` | Keybindings & modal state rules (`keymap-default.ts`) |
| **Preedit** | `builtin.preedit-romaji` | Keystroke → kana/preedit buffer (`preedit-romaji.ts`) |
| **Segmenter** | `builtin.segmenter-basic` | Phrase / bunsetsu boundary splitting (`segmenter-basic.ts`) |
| **Converter** | `builtin.converter-basic` | Candidate ranking, conversion & suggest (`converter-basic.ts`) |
| **Layout** | `builtin.layout-dynamic` | Preedit styling, AUX text & candidate window (`layout-dynamic.ts`) |

---

## Official External Modules

External modules live in standalone repositories and can be imported directly from a Git URL or local repository via CLI or `keybay-settings`:

| Module | Engine | Slots Provided |
|---|---|---|
| [keybay-mozc](https://github.com/neutron42-jp/keybay-mozc) | `mozc_server` IPC | `keymap`, `preedit`, `segmenter`, `converter`, `layout` |
| [keybay-hazkey](https://github.com/neutron42-jp/keybay-hazkey) | `hazkey-server` + Zenzai | `keymap`, `preedit`, `segmenter`, `converter`, `layout` |
| [keybay-meltype](https://github.com/neutron42-jp/keybay-meltype) | Meltype NativeAOT + Mozc + Zenzai | `keymap`, `preedit`, `segmenter`, `converter`, `layout` |

---

## Build, Install & Test

```bash
# Run core, runtime, FFI & Git module import tests
cargo test --workspace

# Build fcitx5 addon (keybay.so), settings UI, desktop entry & SVG icons
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build -j"$(nproc)"
sudo cmake --install build
fcitx5-remote -e && fcitx5 -d
```

---

## Importing Modules & Settings UI

### CLI (`keybayctl`)

```bash
keybayctl import https://github.com/neutron42-jp/keybay-mozc.git
keybayctl import https://github.com/neutron42-jp/keybay-hazkey.git
keybayctl import https://github.com/neutron42-jp/keybay-meltype.git

keybayctl modules          # List imported modules
keybayctl status           # Check live fcitx5 engine generation
keybayctl reload           # Hot-reload config.toml & plugins
```

### Desktop UI (`keybay-settings`)

Launch `keybay-settings` (GTK4 + `libadwaita`):

- **5 Slot Tabs (`Keymap`, `Preedit`, `Segmenter`, `Converter`, `Layout`)**: Pick any active plugin per slot and tweak its slot-scoped settings with live save & reload.
- **`Modules` (Header Bar)**: Open **Module Manager** to add/update/remove modules from Git URL or local path, inspect which of the 5 slots each module provides, and open **Module Settings** (module-wide learning, model/profile, dictionaries, and maintenance tools).
- **Gear Button (`General` Popup)** & **Reload (`↻`)**: View `fcitx5` live status, open config directory, or adjust runtime options (`initial_ime_state`, `log_session_jsonl`, `wasm_timeout_ms`).

---

## Workspace Layout

- `crates/keybay-kernel` — Core 5-slot traits, `SessionState` / `Intent` pipeline, `EffectRegistry`, `ConfigField` / `CustomAction` scopes, and schema validation
- `crates/keybay-js` — QuickJS (`rquickjs`) + `oxc` TypeScript runtime with shared ESM utilities (`plugins/shared/*`) and timeout isolation
- `crates/keybay-wasm` — Wasmtime Component Model (WIT) host with Epoch async wakeup and trap isolation
- `crates/keybay-host` — Multi-generation `KeybayEngine`, C ABI v1 native module loader, Git module importer, `inotify` watcher, JSONL logger, and control IPC
- `crates/keybay-ffi` — C ABI (`libkeybay_core.a`) consumed by `fcitx5-keybay`
- `crates/keybay-cli` — `keybayctl` CLI (`status`, `catalog`, `schemas`, `reload`, `import`, `modules`, `remove`, `test-keys`)
- `fcitx5-keybay` — Thin C++20 `fcitx5` addon (`keybay.so`)
- `keybay-settings` — GTK4 + `libadwaita` settings UI (`dev.keybay.Settings`)
- `assets/icons` — `keybay.svg` application & `fcitx5` SVG icon
- `plugins/` — Built-in fallback TypeScript plugins (`builtin/`) and shared JS/TS helpers (`shared/`)
- `examples/` — Minimal standalone configuration preset (`default.config.toml`)
- `wit/` & `types/` — WIT & TypeScript SDK contracts (`keybay.wit`, `keybay.d.ts`)
