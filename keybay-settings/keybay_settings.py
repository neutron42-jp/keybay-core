#!/usr/bin/env python3
"""Keybay stacked GTK4 + libadwaita settings application."""

from __future__ import annotations

import json
import os
import shutil
import socket
import subprocess
import sys
import threading
import tomllib
import tempfile
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, GLib, Gtk  # noqa: E402


SLOTS: list[tuple[str, str, str, str]] = [
    ("keymap", "Keymap", "Keymap", "input-keyboard-symbolic"),
    ("preedit", "Preedit", "Preedit", "document-edit-symbolic"),
    ("segmenter", "Segmenter", "Segmenter", "edit-cut-symbolic"),
    ("converter", "Converter", "Converter", "system-search-symbolic"),
    ("layout", "Layout", "Layout", "view-list-symbolic"),
]

SLOT_BY_KEY: dict[str, tuple[str, str, str, str]] = {s[0]: s for s in SLOTS}

DEFAULT_SLOTS: dict[str, str] = {
    "keymap": "builtin.keymap-default",
    "preedit": "builtin.preedit-romaji",
    "segmenter": "builtin.segmenter-basic",
    "converter": "builtin.converter-basic",
    "layout": "builtin.layout-dynamic",
}

ALL_HOOK_KEYS: tuple[str, ...] = (
    "raw_key",
    "keymap",
    "preedit",
    "segmenter",
    "convert_request",
    "converter",
    "layout",
)

SLOT_HOOKS: dict[str, list[tuple[str, str]]] = {
    "keymap": [("raw_key", "Before Keymap"), ("keymap", "After Keymap")],
    "preedit": [("preedit", "Middleware")],
    "segmenter": [("segmenter", "Middleware")],
    "converter": [("convert_request", "Before Converter"), ("converter", "Middleware")],
    "layout": [("layout", "Middleware")],
}

HOOK_DISPLAY: dict[str, str] = {
    "raw_key": "Before Keymap",
    "keymap": "After Keymap",
    "preedit": "Preedit",
    "segmenter": "Segmenter",
    "convert_request": "Before Converter",
    "converter": "Converter",
    "layout": "Layout",
}

HOOK_TO_SLOT: dict[str, str] = {
    "raw_key": "keymap",
    "keymap": "keymap",
    "preedit": "preedit",
    "segmenter": "segmenter",
    "convert_request": "converter",
    "converter": "converter",
    "layout": "layout",
}


def insert_middleware_sorted(
    current_ids: list[str],
    new_id: str,
    by_id: dict[str, dict[str, Any]],
) -> list[str]:
    if new_id in current_ids:
        return list(current_ids)

    def prio_of(pid: str) -> int:
        return int((by_id.get(pid) or {}).get("default_priority", 500))

    new_p = prio_of(new_id)
    out = list(current_ids)
    pos = len(out)
    for idx, existing in enumerate(out):
        ep = prio_of(existing)
        if ep > new_p or (ep == new_p and existing > new_id):
            pos = idx
            break
    out.insert(pos, new_id)
    return out

CATEGORY_LABELS: dict[str, tuple[str, str]] = {
    "Input Method": ("Input", "input-keyboard-symbolic"),
    "EN/JP Auto-Detection": ("EN/JP", "preferences-desktop-locale-symbolic"),
    "Conversion & AI": ("AI / Conversion", "system-search-symbolic"),
    "Punctuation & Spaces": ("Punctuation", "format-text-direction-ltr-symbolic"),
    "Key Behavior": ("Keys", "input-keyboard-symbolic"),
    "Display & Learning": ("Display", "view-list-symbolic"),
    "Candidate Selection": ("Candidates", "view-list-symbolic"),
    "Conversion": ("Conversion", "system-search-symbolic"),
    "Typing & Romaji": ("Romaji", "document-edit-symbolic"),
    "Character Form": ("Width", "font-x-generic-symbolic"),
    "Suggest": ("Suggest", "edit-find-symbolic"),
    "Dictionary": ("Dictionary", "accessories-dictionary-symbolic"),
    "Privacy & Learning": ("Privacy & Learning", "security-high-symbolic"),
    "Learning": ("Learning", "document-open-recent-symbolic"),
    "Model": ("Model", "system-run-symbolic"),
    "Profile": ("Profile", "avatar-default-symbolic"),
    "Advanced & Request": ("Advanced", "emblem-system-symbolic"),
}

FALLBACK_MODULE_CATEGORIES = {
    "Privacy & Learning",
    "History & Learning",
    "Learning",
    "Model",
    "Profile",
    "Server",
}

FALLBACK_MODULE_KEYS = {
    "use_input_history",
    "history_learning_level",
    "incognito_mode",
    "presentation_mode",
    "LearningEnabled",
    "ContextualLearning",
    "RomajiTable",
    "SnippetMark",
}

UI_CSS = b"""
.keybay-slot-on {
  border-radius: 6px;
  padding: 3px 6px;
  font-size: 0.78em;
  font-weight: 600;
  background-color: alpha(@accent_bg_color, 0.14);
  border: 1px solid alpha(@accent_bg_color, 0.28);
}
.keybay-slot-off {
  border-radius: 6px;
  padding: 3px 6px;
  font-size: 0.78em;
  opacity: 0.24;
}
.keybay-tab-bar {
  padding: 4px 12px 8px 12px;
}
.keybay-square-btn {
  min-width: 34px;
  min-height: 34px;
  padding: 0;
}
"""

CARD_PAD = 12
CARD_GAP = 8
CARD_ICON_SIZE = 16
CARD_ICON_GAP = 12
CARD_INDENT = CARD_ICON_SIZE + CARD_ICON_GAP


def apply_uniform_margins(widget: Gtk.Widget, pad: int = CARD_PAD) -> None:
    widget.set_margin_top(pad)
    widget.set_margin_bottom(pad)
    widget.set_margin_start(pad)
    widget.set_margin_end(pad)


def make_uniform_pref_page() -> Adw.PreferencesPage:
    page = Adw.PreferencesPage()
    return page


def get_config_dir() -> Path:
    xdg = os.environ.get("XDG_CONFIG_HOME")
    base = Path(xdg) if xdg else Path.home() / ".config"
    return base / "keybay"


def get_control_socket_path() -> Path:
    uid = os.getuid()
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR")
    if runtime_dir:
        return Path(runtime_dir) / f"keybay.{uid}.sock"
    return Path(f"/tmp/keybay.{uid}.sock")


def query_control_socket(
    cmd: str,
    payload: dict[str, Any] | None = None,
    timeout_sec: float = 1.5,
) -> dict[str, Any] | None:
    sock_path = get_control_socket_path()
    if not sock_path.exists():
        return None
    req: dict[str, Any] = {"cmd": cmd}
    if payload:
        req.update(payload)
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(timeout_sec)
            s.connect(str(sock_path))
            s.sendall((json.dumps(req) + "\n").encode("utf-8"))
            chunks: list[bytes] = []
            while True:
                data = s.recv(65536)
                if not data:
                    break
                chunks.append(data)
        line = b"".join(chunks).decode("utf-8", errors="replace").strip()
        if not line:
            return None
        resp = json.loads(line)
        if resp.get("ok"):
            return resp.get("data")
    except OSError:
        return None
    except json.JSONDecodeError:
        return None
    return None


def find_keybayctl() -> str:
    env_bin = os.environ.get("KEYBAYCTL")
    if env_bin and Path(env_bin).is_file():
        return env_bin
    for candidate in (
        shutil.which("keybayctl"),
        str(Path.home() / ".local/bin/keybayctl"),
        "/usr/local/bin/keybayctl",
        "/usr/bin/keybayctl",
    ):
        if candidate and Path(candidate).is_file():
            return candidate
    raise FileNotFoundError("keybayctl executable not found")


def fetch_catalog(config_dir: Path) -> tuple[dict[str, Any], bool]:
    live = query_control_socket("catalog") if config_dir.resolve() == get_config_dir().resolve() else None
    if live is not None:
        return live, True

    ctl = find_keybayctl()
    proc = subprocess.run(
        [ctl, "--config-dir", str(config_dir), "--socket", "/tmp/keybay-offline.sock", "catalog"],
        check=True,
        text=True,
        capture_output=True,
    )
    return json.loads(proc.stdout), False


def fetch_modules(config_dir: Path) -> list[dict[str, Any]]:
    live = query_control_socket("list_modules")
    if isinstance(live, list):
        return live

    ctl = find_keybayctl()
    proc = subprocess.run(
        [ctl, "--config-dir", str(config_dir), "--socket", "/tmp/keybay-offline.sock", "modules"],
        check=True,
        text=True,
        capture_output=True,
    )
    data = json.loads(proc.stdout)
    return data if isinstance(data, list) else []


def run_import_module(config_dir: Path, source: str) -> dict[str, Any]:
    live = query_control_socket("import_module", {"source": source}, timeout_sec=180.0)
    if isinstance(live, dict):
        return live
    ctl = find_keybayctl()
    proc = subprocess.run(
        [ctl, "--config-dir", str(config_dir), "--socket", "/tmp/keybay-offline.sock", "import", source],
        text=True,
        capture_output=True,
    )
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or proc.stdout).strip() or f"import failed ({proc.returncode})")
    return json.loads(proc.stdout)


def run_remove_module(config_dir: Path, name: str) -> None:
    live = query_control_socket("remove_module", {"name": name}, timeout_sec=15.0)
    if live is not None:
        return
    ctl = find_keybayctl()
    proc = subprocess.run(
        [ctl, "--config-dir", str(config_dir), "--socket", "/tmp/keybay-offline.sock", "remove", name],
        text=True,
        capture_output=True,
    )
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or proc.stdout).strip() or f"remove failed ({proc.returncode})")


def run_custom_action(
    config_dir: Path,
    plugin_id: str,
    action_id: str,
    payload: dict[str, Any] | None = None,
) -> dict[str, Any]:
    live = query_control_socket(
        "custom_action",
        {"plugin_id": plugin_id, "action_id": action_id, "payload": payload or {}},
        timeout_sec=15.0,
    )
    if isinstance(live, dict):
        return live
    ctl = find_keybayctl()
    proc = subprocess.run(
        [
            ctl,
            "--config-dir",
            str(config_dir),
            "action",
            plugin_id,
            action_id,
            "--payload",
            json.dumps(payload or {}),
        ],
        text=True,
        capture_output=True,
    )
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or proc.stdout).strip() or f"action '{action_id}' failed")
    try:
        parsed = json.loads(proc.stdout)
        return parsed if isinstance(parsed, dict) else {"message": str(parsed)}
    except json.JSONDecodeError:
        return {"message": proc.stdout.strip() or "Done"}


def load_config_toml(config_path: Path) -> dict[str, Any]:
    if not config_path.is_file():
        return {
            "slots": dict(DEFAULT_SLOTS),
            "middlewares": {},
            "runtime": {"log_session_jsonl": False, "wasm_timeout_ms": 50},
            "plugins": {},
        }
    with config_path.open("rb") as f:
        data = tomllib.load(f)
    raw_slots = data.get("slots", {})
    if not isinstance(raw_slots, dict):
        raw_slots = {}
    data["slots"] = {k: raw_slots.get(k, v) for k, v in DEFAULT_SLOTS.items()}
    raw_mw = data.get("middlewares", {})
    data["middlewares"] = raw_mw if isinstance(raw_mw, dict) else {}
    data.setdefault("runtime", {})
    data.setdefault("plugins", {})
    return data


def _toml_val(val: Any) -> str:
    if isinstance(val, bool):
        return "true" if val else "false"
    if isinstance(val, int):
        return str(val)
    if isinstance(val, float):
        return repr(val)
    if isinstance(val, str):
        escaped = val.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
        return f'"{escaped}"'
    if isinstance(val, list):
        return "[" + ", ".join(_toml_val(x) for x in val) + "]"
    return _toml_val(str(val))


def _toml_key(key: str) -> str:
    if key and all(c.isalnum() or c in "-_" for c in key):
        return key
    escaped = key.replace("\\", "\\\\").replace('"', '\\"')
    return f'"{escaped}"'


def dump_config_toml(data: dict[str, Any]) -> str:
    lines: list[str] = [
        "# Keybay configuration (managed by keybay-settings; hot-reloaded via inotify)",
        "",
        "[slots]",
    ]
    slots = data.get("slots", {})
    for slot_key, *_rest in SLOTS:
        val = slots.get(slot_key, DEFAULT_SLOTS[slot_key])
        lines.append(f"{slot_key} = {_toml_val(val)}")

    middlewares = data.get("middlewares", {})
    if isinstance(middlewares, dict):
        non_empty_hooks = [
            hk for hk in ALL_HOOK_KEYS if isinstance(middlewares.get(hk), list) and middlewares[hk]
        ]
        if non_empty_hooks:
            lines.extend(["", "[middlewares]"])
            for hk in non_empty_hooks:
                lines.append(f"{hk} = {_toml_val(middlewares[hk])}")

    runtime = data.get("runtime", {})
    if runtime:
        lines.extend(["", "[runtime]"])
        for k in sorted(runtime.keys()):
            lines.append(f"{_toml_key(k)} = {_toml_val(runtime[k])}")

    plugins = data.get("plugins", {})
    for plugin_id in sorted(plugins.keys()):
        tbl = plugins[plugin_id]
        if not isinstance(tbl, dict) or not tbl:
            continue
        lines.extend(["", f"[plugins.{_toml_key(plugin_id)}]"])
        for k, v in tbl.items():
            lines.append(f"{_toml_key(k)} = {_toml_val(v)}")

    lines.append("")
    return "\n".join(lines)


def save_config_toml(config_path: Path, data: dict[str, Any]) -> None:
    config_path.parent.mkdir(parents=True, exist_ok=True)
    content = dump_config_toml(data)
    config_path.write_text(content, encoding="utf-8")


def format_gdk_key_combo(keyval: int, state: Gdk.ModifierType) -> str | None:
    name = Gdk.keyval_name(keyval)
    if not name:
        return None
    if name in (
        "Shift_L",
        "Shift_R",
        "Control_L",
        "Control_R",
        "Alt_L",
        "Alt_R",
        "Super_L",
        "Super_R",
        "Meta_L",
        "Meta_R",
    ):
        return None

    alias = {
        "ISO_Left_Tab": "Tab",
        "Return": "Return",
        "KP_Enter": "Return",
        "space": "Space",
        "BackSpace": "BackSpace",
        "Escape": "Escape",
        "Delete": "Delete",
    }.get(name, name)

    mods: list[str] = []
    if state & Gdk.ModifierType.CONTROL_MASK:
        mods.append("Ctrl")
    if state & Gdk.ModifierType.ALT_MASK:
        mods.append("Alt")
    if state & Gdk.ModifierType.SUPER_MASK:
        mods.append("Super")
    if state & Gdk.ModifierType.SHIFT_MASK and not (len(alias) == 1 and alias.isalpha() and not mods):
        mods.append("Shift")

    if len(alias) == 1 and alias.isalpha():
        alias = alias.lower()

    return "+".join([*mods, alias])


def split_field_category(field: dict[str, Any]) -> tuple[str | None, dict[str, Any]]:
    desc = field.get("description") or ""
    if desc.startswith("[") and "]" in desc:
        end = desc.index("]")
        cat = desc[1:end].strip()
        rest = desc[end + 1 :].lstrip()
        cloned = dict(field)
        cloned["description"] = rest
        return (cat or None), cloned
    return None, field


def is_module_scoped_field(field: dict[str, Any]) -> bool:
    scope = field.get("scope")
    if scope == "module":
        return True
    if scope == "slot":
        return False
    cat, _ = split_field_category(field)
    if cat in FALLBACK_MODULE_CATEGORIES:
        return True
    return field.get("key") in FALLBACK_MODULE_KEYS


def is_module_scoped_action(act: dict[str, Any]) -> bool:
    scope = act.get("scope")
    if scope == "slot":
        return False
    return True


def plugin_belongs_to_module(meta: dict[str, Any], slug: str) -> bool:
    mslug = meta.get("module_slug")
    if mslug:
        return mslug == slug
    pid = meta.get("id", "")
    return pid == slug or pid.startswith(f"{slug}.")


def module_slug_for_plugin(meta: dict[str, Any], modules: list[dict[str, Any]]) -> str | None:
    mslug = meta.get("module_slug")
    if mslug:
        return mslug
    pid = meta.get("id", "")
    for m in modules:
        s = m.get("slug", "")
        if s and (pid == s or pid.startswith(f"{s}.")):
            return s
    return None


def make_slot_badge(label_text: str, icon_name: str, active: bool) -> Gtk.Widget:
    box = Gtk.Box(
        orientation=Gtk.Orientation.HORIZONTAL,
        spacing=4,
        halign=Gtk.Align.FILL,
        hexpand=True,
    )
    box.add_css_class("keybay-slot-on" if active else "keybay-slot-off")
    box.set_valign(Gtk.Align.CENTER)
    inner = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=4, halign=Gtk.Align.CENTER, hexpand=True)
    inner.append(Gtk.Image(icon_name=icon_name, pixel_size=12))
    inner.append(Gtk.Label(label=label_text))
    box.append(inner)
    return box


def make_icon_button(icon_name: str, label: str = "", tooltip: str = "") -> Gtk.Button:
    btn = Gtk.Button()
    btn.set_valign(Gtk.Align.CENTER)
    if tooltip:
        btn.set_tooltip_text(tooltip)
    if label:
        inner = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        inner.append(Gtk.Image(icon_name=icon_name, pixel_size=16))
        inner.append(Gtk.Label(label=label))
        btn.set_child(inner)
    else:
        btn.set_icon_name(icon_name)
    return btn


def icon_for_field(field: dict[str, Any], cat: str | None = None) -> str:
    if cat and cat in CATEGORY_LABELS:
        return CATEGORY_LABELS[cat][1]
    key = field.get("key", "")
    if "zenzai" in key:
        return "system-search-symbolic"
    if "popup" in key or "aux" in key or "meaning" in key:
        return "view-list-symbolic"
    if "mode" in key or "sands" in key or "shift" in key:
        return "input-keyboard-symbolic"
    kind = (field.get("spec") or {}).get("kind")
    return {
        "keybind": "input-keyboard-symbolic",
        "file_path": "folder-open-symbolic",
        "select": "view-list-symbolic",
        "int_range": "preferences-other-symbolic",
        "float_range": "preferences-other-symbolic",
        "toggle": "preferences-other-symbolic",
    }.get(kind, "document-edit-symbolic")


def icon_for_action(act_id: str) -> str:
    if "clear" in act_id or "reset" in act_id:
        return "edit-clear-symbolic"
    if "sync" in act_id or "reload" in act_id or "check" in act_id:
        return "view-refresh-symbolic"
    if "dict" in act_id or "word" in act_id:
        return "accessories-dictionary-symbolic"
    if "dir" in act_id or "folder" in act_id:
        return "folder-open-symbolic"
    if "about" in act_id:
        return "help-about-symbolic"
    return "emblem-system-symbolic"


class KeyCaptureDialog(Adw.Window):
    def __init__(self, parent: Gtk.Window, field_label: str, existing: str, on_apply: Any) -> None:
        super().__init__(transient_for=parent, modal=True, title=field_label)
        self.set_default_size(340, 180)
        self._existing = existing.strip()
        self._on_apply = on_apply
        self._captured: str = ""
        self._shift_down = False
        self._other_key = False

        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=CARD_PAD)
        apply_uniform_margins(box, CARD_PAD)

        header = Adw.HeaderBar()
        toolbar = Adw.ToolbarView()
        toolbar.add_top_bar(header)
        toolbar.set_content(box)
        self.set_content(toolbar)

        top_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, halign=Gtk.Align.CENTER)
        top_row.append(Gtk.Image(icon_name="input-keyboard-symbolic", pixel_size=20))
        top_row.append(Gtk.Label(label=field_label))
        box.append(top_row)

        self._preview = Gtk.Label(label="Waiting…")
        self._preview.add_css_class("title-2")
        box.append(self._preview)

        btn_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, halign=Gtk.Align.END)
        cancel_btn = Gtk.Button(label="Cancel")
        cancel_btn.connect("clicked", lambda *_: self.close())
        self._append_btn = Gtk.Button(label="Append")
        self._append_btn.set_sensitive(False)
        self._append_btn.connect("clicked", lambda *_: self._finish(append=True))
        self._replace_btn = Gtk.Button(label="Replace")
        self._replace_btn.add_css_class("suggested-action")
        self._replace_btn.set_sensitive(False)
        self._replace_btn.connect("clicked", lambda *_: self._finish(append=False))
        btn_box.append(cancel_btn)
        if self._existing:
            btn_box.append(self._append_btn)
        btn_box.append(self._replace_btn)
        box.append(btn_box)

        ctrl = Gtk.EventControllerKey()
        ctrl.connect("key-pressed", self._on_key_pressed)
        ctrl.connect("key-released", self._on_key_released)
        self.add_controller(ctrl)

    def _set_captured(self, combo: str) -> None:
        self._captured = combo
        self._preview.set_text(combo)
        self._replace_btn.set_sensitive(True)
        self._append_btn.set_sensitive(True)

    def _on_key_pressed(self, _ctrl: Gtk.EventControllerKey, keyval: int, _keycode: int, state: Gdk.ModifierType) -> bool:
        name = Gdk.keyval_name(keyval) or ""
        if name in ("Shift_L", "Shift_R"):
            self._shift_down = True
            self._other_key = False
            return True
        if self._shift_down:
            self._other_key = True
        combo = format_gdk_key_combo(keyval, state)
        if combo:
            self._set_captured(combo)
        return True

    def _on_key_released(self, _ctrl: Gtk.EventControllerKey, keyval: int, _keycode: int, _state: Gdk.ModifierType) -> None:
        name = Gdk.keyval_name(keyval) or ""
        if name in ("Shift_L", "Shift_R") and self._shift_down and not self._other_key:
            self._shift_down = False
            self._set_captured(f"{name}+tap")
        elif name in ("Shift_L", "Shift_R"):
            self._shift_down = False

    def _finish(self, append: bool) -> None:
        if not self._captured:
            return
        if append and self._existing:
            parts = [p.strip() for p in self._existing.split(",") if p.strip()]
            if self._captured not in parts:
                parts.append(self._captured)
            self._on_apply(", ".join(parts))
        else:
            self._on_apply(self._captured)
        self.close()


def open_add_source_dialog(
    parent: Gtk.Window,
    title: str,
    entry_label: str,
    folder_mode: bool,
    on_submit: Any,
) -> Adw.Dialog:
    dlg = Adw.Dialog(title=title, content_width=440)
    toolbar = Adw.ToolbarView()
    hdr = Adw.HeaderBar()
    cancel_btn = Gtk.Button(label="Cancel")
    cancel_btn.connect("clicked", lambda *_: dlg.close())
    hdr.pack_start(cancel_btn)

    add_btn = Gtk.Button(label="Add")
    add_btn.add_css_class("suggested-action")
    hdr.pack_end(add_btn)
    toolbar.add_top_bar(hdr)

    body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=CARD_PAD)
    apply_uniform_margins(body, CARD_PAD)
    listbox = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE)
    listbox.add_css_class("boxed-list")
    entry = Adw.EntryRow(title=entry_label)
    browse_btn = make_icon_button("folder-open-symbolic", tooltip="Browse")

    def on_browse(*_args: Any) -> None:
        fd = Gtk.FileDialog(title=title)

        def done(d: Gtk.FileDialog, res: Gio.AsyncResult) -> None:
            try:
                f = d.select_folder_finish(res) if folder_mode else d.open_finish(res)
                if f and f.get_path():
                    entry.set_text(f.get_path())
            except GLib.Error:
                pass

        if folder_mode:
            fd.select_folder(parent, None, done)
        else:
            fd.open(parent, None, done)

    browse_btn.connect("clicked", on_browse)
    entry.add_suffix(browse_btn)
    listbox.append(entry)
    body.append(listbox)
    toolbar.set_content(body)
    dlg.set_child(toolbar)

    def submit(*_args: Any) -> None:
        src = entry.get_text().strip()
        dlg.close()
        on_submit(src)

    add_btn.connect("clicked", submit)
    entry.connect("entry-activated", submit)
    dlg.present(parent)
    return dlg


class ModuleManagerWindow(Adw.Window):
    def __init__(self, owner: KeybaySettingsWindow, initial_module_slug: str | None = None) -> None:
        super().__init__(transient_for=owner, modal=False, title="Modules")
        self.set_default_size(680, 580)
        self._owner = owner

        self._nav = Adw.NavigationView()
        self._toast_overlay = Adw.ToastOverlay()
        self._toast_overlay.set_child(self._nav)
        self.set_content(self._toast_overlay)

        root_page = Adw.NavigationPage(title="Modules")
        toolbar = Adw.ToolbarView()
        hdr = Adw.HeaderBar()
        self._add_btn = make_icon_button("list-add-symbolic", "Add", "Add Module")
        self._add_btn.connect("clicked", lambda *_: self.open_add_dialog())
        hdr.pack_end(self._add_btn)
        toolbar.add_top_bar(hdr)

        pref_page = Adw.PreferencesPage()
        toolbar.set_content(pref_page)
        root_page.set_child(toolbar)
        self._nav.add(root_page)

        self._busy_grp = Adw.PreferencesGroup()
        self._busy_row = Adw.ActionRow(title="Importing…")
        self._busy_row.add_prefix(Gtk.Spinner(spinning=True))
        self._busy_grp.add(self._busy_row)
        self._busy_grp.set_visible(False)
        pref_page.add(self._busy_grp)

        # Installed modules group
        self._list_grp = Adw.PreferencesGroup(title="Installed")
        pref_page.add(self._list_grp)
        self._rows: list[Gtk.Widget] = []

        self.refresh()
        if initial_module_slug:
            self.open_module_settings(initial_module_slug)

    def _toast(self, msg: str) -> None:
        self._toast_overlay.add_toast(Adw.Toast(title=msg))

    def open_add_dialog(self) -> Adw.Dialog:
        return open_add_source_dialog(
            self,
            title="Add Module",
            entry_label="Git URL / Path",
            folder_mode=True,
            on_submit=self._start_import,
        )

    def _start_import(self, source: str) -> None:
        src = source.strip()
        if not src:
            self._toast("Missing path or URL")
            return
        self._add_btn.set_sensitive(False)
        self._busy_row.set_subtitle(GLib.markup_escape_text(src))
        self._busy_grp.set_visible(True)

        def worker() -> None:
            try:
                rec = run_import_module(self._owner._config_dir, src)
                GLib.idle_add(self._on_import_done, rec.get("slug", src), None)
            except Exception as exc:
                GLib.idle_add(self._on_import_done, None, str(exc))

        threading.Thread(target=worker, daemon=True).start()

    def _on_import_done(self, slug: str | None, err: str | None) -> bool:
        self._add_btn.set_sensitive(True)
        self._busy_grp.set_visible(False)
        if err:
            self._toast(f"Failed: {err}")
        else:
            self._toast(f"Added: {slug}")
            self._owner.reload_all(trigger_ipc_reload=False)
            self.refresh()
        return False

    def _confirm_remove(self, slug: str, title: str) -> None:
        dlg = Adw.AlertDialog(
            heading="Remove",
            body=f"{title} ({slug})",
        )
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("delete", "Remove")
        dlg.set_response_appearance("delete", Adw.ResponseAppearance.DESTRUCTIVE)
        dlg.set_default_response("cancel")

        def on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp != "delete":
                return
            try:
                run_remove_module(self._owner._config_dir, slug)
                self._toast(f"Removed: {slug}")
                self._owner.reload_all(trigger_ipc_reload=False)
                self.refresh()
            except Exception as exc:
                self._toast(f"Failed: {exc}")

        dlg.connect("response", on_resp)
        dlg.present(self)

    def _module_plugins_and_slots(self, slug: str) -> tuple[list[dict[str, Any]], list[str]]:
        plugins = self._owner._catalog.get("plugins", [])
        owned = [p for p in plugins if plugin_belongs_to_module(p, slug)]
        slot_order = [s[0] for s in SLOTS]
        provides_set: set[str] = set()
        for p in owned:
            for sk in p.get("provides") or []:
                provides_set.add(sk)
        ordered_slots = [sk for sk in slot_order if sk in provides_set]
        return owned, ordered_slots

    def _has_module_settings(self, owned: list[dict[str, Any]]) -> bool:
        for p in owned:
            s = p.get("config_schema") or {}
            if any(is_module_scoped_field(f) for f in s.get("fields") or []):
                return True
            if any(is_module_scoped_action(a) for a in s.get("custom_actions") or []):
                return True
        return False

    def refresh(self) -> None:
        for r in self._rows:
            self._list_grp.remove(r)
        self._rows.clear()

        modules = self._owner._modules
        if not modules:
            empty = Adw.ActionRow(title="No Modules")
            empty.add_prefix(Gtk.Image(icon_name="application-x-addon-symbolic"))
            self._list_grp.add(empty)
            self._rows.append(empty)
            return

        for m in modules:
            slug = m.get("slug", "module")
            manifest = m.get("manifest") or {}
            title = manifest.get("name") or slug
            ver = manifest.get("version") or ""
            src = m.get("source", "")
            owned, provided_slots = self._module_plugins_and_slots(slug)
            has_settings = self._has_module_settings(owned)

            row = Adw.PreferencesRow()
            outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=CARD_GAP)
            apply_uniform_margins(outer, CARD_PAD)

            top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=CARD_ICON_GAP)
            top.append(Gtk.Image(icon_name="application-x-addon-symbolic", pixel_size=CARD_ICON_SIZE))

            title_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, hexpand=True)
            name_lbl = Gtk.Label(label=title, xalign=0)
            name_lbl.add_css_class("heading")
            name_lbl.set_ellipsize(3)
            title_box.append(name_lbl)
            meta_txt = f"{slug} · v{ver}" if ver else slug
            meta_lbl = Gtk.Label(label=meta_txt)
            meta_lbl.add_css_class("dim-label")
            meta_lbl.add_css_class("caption")
            title_box.append(meta_lbl)
            if src:
                title_box.set_tooltip_text(src)
            top.append(title_box)

            actions = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=2)
            cfg_btn = make_icon_button("emblem-system-symbolic", tooltip="Settings")
            cfg_btn.add_css_class("flat")
            cfg_btn.add_css_class("keybay-square-btn")
            cfg_btn.set_sensitive(has_settings)
            cfg_btn.connect("clicked", lambda _b, s=slug: self.open_module_settings(s))
            actions.append(cfg_btn)

            upd_btn = make_icon_button("view-refresh-symbolic", tooltip="Update")
            upd_btn.add_css_class("flat")
            upd_btn.add_css_class("keybay-square-btn")
            upd_btn.connect("clicked", lambda _b, s=src: self._start_import(s))
            actions.append(upd_btn)

            rem_btn = make_icon_button("user-trash-symbolic", tooltip="Remove")
            rem_btn.add_css_class("flat")
            rem_btn.add_css_class("destructive-action")
            rem_btn.add_css_class("keybay-square-btn")
            rem_btn.connect("clicked", lambda _b, s=slug, t=title: self._confirm_remove(s, t))
            actions.append(rem_btn)

            top.append(actions)
            outer.append(top)

            provided_set = set(provided_slots)
            caps_strip = Gtk.Box(
                orientation=Gtk.Orientation.HORIZONTAL,
                spacing=4,
                homogeneous=True,
                margin_start=CARD_INDENT,
            )
            for sk, slot_lbl, _st, icon_name in SLOTS:
                caps_strip.append(make_slot_badge(slot_lbl, icon_name, active=(sk in provided_set)))
            outer.append(caps_strip)

            row.set_child(outer)
            self._list_grp.add(row)
            self._rows.append(row)

    def open_module_settings(self, slug: str) -> None:
        m_meta = next((m for m in self._owner._modules if m.get("slug") == slug), None)
        title = ((m_meta or {}).get("manifest") or {}).get("name") or slug
        owned, _ = self._module_plugins_and_slots(slug)

        nav_page = Adw.NavigationPage(title=f"{title} — Settings", tag=f"module:{slug}")
        toolbar = Adw.ToolbarView()
        toolbar.add_top_bar(Adw.HeaderBar())
        pref_page = Adw.PreferencesPage()
        toolbar.set_content(pref_page)
        nav_page.set_child(toolbar)

        built_any = False
        for p in owned:
            groups = self._owner._build_plugin_groups(
                p,
                scope="module",
                parent_win=self,
                toast_fn=self._toast,
            )
            for grp in groups:
                pref_page.add(grp)
                built_any = True

        if not built_any:
            grp = Adw.PreferencesGroup()
            empty = Adw.ActionRow(title="No Settings")
            empty.add_prefix(Gtk.Image(icon_name="emblem-system-symbolic"))
            grp.add(empty)
            pref_page.add(grp)

        self._nav.push(nav_page)


class PluginManagerWindow(Adw.Window):
    def __init__(self, owner: KeybaySettingsWindow) -> None:
        super().__init__(transient_for=owner, modal=False, title="Plugins")
        self.set_default_size(640, 560)
        self._owner = owner

        self._toast_overlay = Adw.ToastOverlay()
        self.set_content(self._toast_overlay)

        toolbar = Adw.ToolbarView()
        hdr = Adw.HeaderBar()
        self._add_btn = make_icon_button("list-add-symbolic", "Add", "Add Plugin")
        self._add_btn.connect("clicked", lambda *_: self.open_add_dialog())
        hdr.pack_end(self._add_btn)
        toolbar.add_top_bar(hdr)

        pref_page = Adw.PreferencesPage()
        toolbar.set_content(pref_page)
        self._toast_overlay.set_child(toolbar)

        self._busy_grp = Adw.PreferencesGroup()
        self._busy_row = Adw.ActionRow(title="Installing…")
        self._busy_row.add_prefix(Gtk.Spinner(spinning=True))
        self._busy_grp.add(self._busy_row)
        self._busy_grp.set_visible(False)
        pref_page.add(self._busy_grp)

        self._list_grp = Adw.PreferencesGroup(title="Plugins")
        pref_page.add(self._list_grp)
        self._rows: list[Gtk.Widget] = []

        self.refresh()

    def _toast(self, msg: str) -> None:
        self._toast_overlay.add_toast(Adw.Toast(title=msg))

    def open_add_dialog(self) -> Adw.Dialog:
        return open_add_source_dialog(
            self,
            title="Add Plugin",
            entry_label="URL / Path",
            folder_mode=False,
            on_submit=self._install_plugin_from_source,
        )

    def _user_plugin_files(self) -> dict[str, Path]:
        pdir = self._owner._config_dir / "plugins"
        if not pdir.is_dir():
            return {}
        return {
            p.stem: p
            for p in sorted(pdir.iterdir())
            if p.is_file() and p.suffix in (".ts", ".js", ".mjs")
        }

    def _find_plugin_file(self, pid: str) -> Path | None:
        pdir = self._owner._config_dir / "plugins"
        if not pdir.is_dir():
            return None
        for f in sorted(pdir.iterdir()):
            if f.is_file() and f.suffix in (".ts", ".js", ".mjs"):
                if f.stem == pid:
                    return f
                try:
                    txt = f.read_text(encoding="utf-8", errors="ignore")
                    if f"'{pid}'" in txt or f'"{pid}"' in txt:
                        return f
                except OSError:
                    pass
        return None

    def _copy_plugin_files(self, src_str: str) -> list[Path]:
        plugins_dir = self._owner._config_dir / "plugins"
        plugins_dir.mkdir(parents=True, exist_ok=True)
        valid_exts = (".ts", ".js", ".mjs")

        if src_str.startswith(("http://", "https://")):
            parsed = urllib.parse.urlparse(src_str)
            path_parts = [p for p in parsed.path.split("/") if p]
            # Convert GitHub web blob URL to raw URL automatically
            if parsed.netloc == "github.com" and len(path_parts) >= 5 and path_parts[2] == "blob":
                raw_path = "/".join([path_parts[0], path_parts[1], *path_parts[3:]])
                src_str = f"https://raw.githubusercontent.com/{raw_path}"
                parsed = urllib.parse.urlparse(src_str)
                path_parts = [p for p in parsed.path.split("/") if p]

            is_git_repo = src_str.endswith(".git") or (
                parsed.netloc in ("github.com", "gitlab.com", "codeberg.org")
                and len(path_parts) == 2
                and not Path(path_parts[-1]).suffix
            )
            if is_git_repo:
                with tempfile.TemporaryDirectory(prefix="keybay-plugin-git-") as tmpd:
                    proc = subprocess.run(
                        ["git", "clone", "--depth", "1", src_str, tmpd],
                        text=True,
                        capture_output=True,
                        timeout=60,
                    )
                    if proc.returncode != 0:
                        raise RuntimeError(proc.stderr.strip() or f"git clone failed ({proc.returncode})")
                    copied: list[Path] = []
                    root = Path(tmpd)
                    for cand_dir in (root / "plugins", root / "examples" / "plugins", root):
                        if not cand_dir.is_dir():
                            continue
                        for f in sorted(cand_dir.iterdir()):
                            if (
                                f.is_file()
                                and f.suffix in valid_exts
                                and not f.name.endswith(".d.ts")
                            ):
                                dest = plugins_dir / f.name
                                shutil.copy2(f, dest)
                                copied.append(dest)
                    if not copied:
                        raise RuntimeError("No .ts/.js plugin files found in repo")
                    return copied

            req = urllib.request.Request(src_str, headers={"User-Agent": "Keybay-Settings/1.0"})
            with urllib.request.urlopen(req, timeout=20) as resp:
                data = resp.read()
            text = data.decode("utf-8")
            name = Path(urllib.parse.unquote(parsed.path)).name
            if not name.endswith(valid_exts) or name.endswith(".d.ts"):
                name = (Path(name).stem or "plugin") + ".ts"
            dest = plugins_dir / name
            dest.write_text(text, encoding="utf-8")
            return [dest]

        clean = src_str[7:] if src_str.startswith("file://") else src_str
        src_path = Path(clean).expanduser()
        if src_path.is_dir():
            copied = []
            for f in sorted(src_path.iterdir()):
                if f.is_file() and f.suffix in valid_exts and not f.name.endswith(".d.ts"):
                    dest = plugins_dir / f.name
                    shutil.copy2(f, dest)
                    copied.append(dest)
            if not copied:
                raise RuntimeError(f"No plugins in {src_path}")
            return copied

        if not src_path.is_file():
            raise RuntimeError(f"Not found: {src_path}")
        if src_path.suffix not in valid_exts or src_path.name.endswith(".d.ts"):
            raise RuntimeError("Unsupported file (.ts / .js / .mjs)")
        dest = plugins_dir / src_path.name
        shutil.copy2(src_path, dest)
        return [dest]

    def _install_plugin_from_source(self, source: str, async_mode: bool = True) -> None:
        src_str = source.strip()
        if not src_str:
            self._toast("Missing URL or path")
            return

        if not async_mode:
            try:
                copied = self._copy_plugin_files(src_str)
                self._finish_plugin_install(copied, None)
            except Exception as exc:
                self._finish_plugin_install([], str(exc))
            return

        self._add_btn.set_sensitive(False)
        self._busy_row.set_subtitle(GLib.markup_escape_text(src_str))
        self._busy_grp.set_visible(True)

        def worker() -> None:
            try:
                copied = self._copy_plugin_files(src_str)
                GLib.idle_add(self._finish_plugin_install, copied, None)
            except Exception as exc:
                GLib.idle_add(self._finish_plugin_install, [], str(exc))

        threading.Thread(target=worker, daemon=True).start()

    def _finish_plugin_install(self, copied: list[Path], err: str | None) -> bool:
        self._add_btn.set_sensitive(True)
        self._busy_grp.set_visible(False)
        if err:
            self._toast(f"Failed: {err}")
            return False

        before_ids = {p["id"] for p in self._owner._catalog.get("plugins", [])}
        self._owner.reload_all(trigger_ipc_reload=True)
        after_plugins = self._owner._catalog.get("plugins", [])
        by_id = {p["id"]: p for p in after_plugins}

        added_names: list[str] = []
        dest_set = set(copied)
        for p in after_plugins:
            if p["id"] not in before_ids or self._find_plugin_file(p["id"]) in dest_set:
                for hk in p.get("hooks") or []:
                    sk = HOOK_TO_SLOT.get(hk, hk)
                    self._owner._add_middleware(sk, hk, p["id"], by_id)
                added_names.append(p.get("name", p["id"]))

        label = ", ".join(added_names) if added_names else ", ".join(p.name for p in copied)
        self._toast(f"Added: {label}")
        self.refresh()
        return False

    def _confirm_remove_plugin(self, pid: str, name: str, file_path: Path) -> None:
        dlg = Adw.AlertDialog(heading="Remove", body=f"{name} ({pid})")
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("delete", "Remove")
        dlg.set_response_appearance("delete", Adw.ResponseAppearance.DESTRUCTIVE)
        dlg.set_default_response("cancel")

        def on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp != "delete":
                return
            try:
                mw_cfg = self._owner._config.setdefault("middlewares", {})
                for hk in ALL_HOOK_KEYS:
                    cur = list(mw_cfg.get(hk) or [])
                    if pid in cur:
                        mw_cfg[hk] = [x for x in cur if x != pid]
                self._owner._save_now()
                file_path.unlink(missing_ok=True)
                self._toast(f"Removed: {pid}")
                self._owner.reload_all(trigger_ipc_reload=True)
                self.refresh()
            except Exception as exc:
                self._toast(f"Failed: {exc}")

        dlg.connect("response", on_resp)
        dlg.present(self)

    def refresh(self) -> None:
        for r in self._rows:
            self._list_grp.remove(r)
        self._rows.clear()

        plugins = self._owner._catalog.get("plugins", [])
        by_id = {p["id"]: p for p in plugins}
        mw_plugins = [p for p in plugins if (p.get("hooks") or [])]
        if not mw_plugins:
            empty = Adw.ActionRow(title="No Plugins")
            empty.add_prefix(Gtk.Image(icon_name="insert-object-symbolic"))
            self._list_grp.add(empty)
            self._rows.append(empty)
            return

        mw_cfg = self._owner._config.get("middlewares", {})
        for p in mw_plugins:
            pid = p["id"]
            name = p.get("name", pid)
            prio = p.get("default_priority", 500)
            hooks = list(p.get("hooks") or [])
            user_file = None if pid.startswith("builtin.") else self._find_plugin_file(pid)

            schema = p.get("config_schema") or {}
            has_opts = any(not is_module_scoped_field(f) for f in (schema.get("fields") or [])) or any(
                not is_module_scoped_action(a) for a in (schema.get("custom_actions") or [])
            )

            row = Adw.PreferencesRow()
            outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=CARD_GAP)
            apply_uniform_margins(outer, CARD_PAD)

            top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=CARD_ICON_GAP)
            top.append(Gtk.Image(icon_name="insert-object-symbolic", pixel_size=CARD_ICON_SIZE))

            title_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, hexpand=True)
            name_lbl = Gtk.Label(label=name, xalign=0)
            name_lbl.add_css_class("heading")
            name_lbl.set_ellipsize(3)
            title_box.append(name_lbl)
            meta_lbl = Gtk.Label(label=f"{pid} · p{prio}")
            meta_lbl.add_css_class("dim-label")
            meta_lbl.add_css_class("caption")
            title_box.append(meta_lbl)
            if user_file is not None:
                title_box.set_tooltip_text(str(user_file))
            top.append(title_box)

            actions = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=2)
            cfg_btn = make_icon_button("emblem-system-symbolic", tooltip="Settings")
            cfg_btn.add_css_class("flat")
            cfg_btn.add_css_class("keybay-square-btn")
            cfg_btn.set_sensitive(has_opts)
            cfg_btn.connect(
                "clicked",
                lambda _b, m=p: self._owner._open_middleware_settings_dialog(m, parent=self),
            )
            actions.append(cfg_btn)

            rem_btn = make_icon_button("user-trash-symbolic", tooltip="Remove")
            rem_btn.add_css_class("flat")
            rem_btn.add_css_class("destructive-action")
            rem_btn.add_css_class("keybay-square-btn")
            rem_btn.set_sensitive(user_file is not None)
            if user_file is not None:
                rem_btn.connect(
                    "clicked",
                    lambda _b, i=pid, n=name, f=user_file: self._confirm_remove_plugin(i, n, f),
                )
            actions.append(rem_btn)

            top.append(actions)
            outer.append(top)

            hooks_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12, margin_start=CARD_INDENT)
            for hk in hooks:
                lbl_txt = HOOK_DISPLAY.get(hk, hk)
                sk = HOOK_TO_SLOT.get(hk, hk)
                active_list = list(mw_cfg.get(hk) or [])
                active = pid in active_list

                pill = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
                pill.set_valign(Gtk.Align.CENTER)
                hlbl = Gtk.Label(label=lbl_txt)
                hlbl.add_css_class("caption")
                sw = Gtk.Switch(active=active, valign=Gtk.Align.CENTER)

                def on_toggle(
                    s: Gtk.Switch,
                    _p: Any,
                    hook_key: str = hk,
                    slot_key: str = sk,
                    plugin_id: str = pid,
                ) -> None:
                    cur = list(self._owner._config.setdefault("middlewares", {}).get(hook_key) or [])
                    if s.get_active() and plugin_id not in cur:
                        self._owner._add_middleware(slot_key, hook_key, plugin_id, by_id)
                    elif not s.get_active() and plugin_id in cur:
                        self._owner._remove_middleware(slot_key, hook_key, cur.index(plugin_id))

                sw.connect("notify::active", on_toggle)
                pill.append(hlbl)
                pill.append(sw)
                hooks_box.append(pill)

            outer.append(hooks_box)
            row.set_child(outer)
            self._list_grp.add(row)
            self._rows.append(row)


class KeybaySettingsWindow(Adw.ApplicationWindow):
    def __init__(self, app: Adw.Application, config_dir: Path) -> None:
        super().__init__(application=app, title="Keybay", icon_name="dev.keybay.Settings")
        self.set_default_size(900, 740)

        css = Gtk.CssProvider()
        css.load_from_data(UI_CSS)
        display = Gdk.Display.get_default()
        if display is not None:
            Gtk.StyleContext.add_provider_for_display(
                display, css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
            )

        self._config_dir = config_dir
        self._config_path = config_dir / "config.toml"
        self._save_timer_id: int | None = None
        self._rebuilding = False
        self._manager_win: ModuleManagerWindow | None = None
        self._plugin_mgr_win: PluginManagerWindow | None = None
        self._general_dlg: Adw.PreferencesDialog | None = None
        self._status_row: Adw.ActionRow | None = None
        self._status_icon: Gtk.Image | None = None
        self._last_error: str | None = None

        self._stack = Adw.ViewStack()

        header = Adw.HeaderBar()
        header.set_title_widget(Gtk.Box())
        hdr_brand = Gtk.Box(
            orientation=Gtk.Orientation.HORIZONTAL,
            spacing=8,
            valign=Gtk.Align.CENTER,
            margin_start=6,
        )
        hdr_brand.append(Gtk.Image(icon_name="dev.keybay.Settings", pixel_size=22))
        hdr_title = Gtk.Label(label="Keybay")
        hdr_title.add_css_class("heading")
        hdr_brand.append(hdr_title)
        header.pack_start(hdr_brand)

        hdr_reload_btn = Gtk.Button(
            icon_name="view-refresh-symbolic",
            tooltip_text="Reload",
        )
        hdr_reload_btn.add_css_class("keybay-square-btn")
        hdr_reload_btn.connect("clicked", lambda *_: self.reload_all(trigger_ipc_reload=True))
        header.pack_end(hdr_reload_btn)

        hdr_modules_btn = make_icon_button("application-x-addon-symbolic", "Modules", "Manage Modules")
        hdr_modules_btn.connect("clicked", lambda *_: self.open_module_manager())
        header.pack_end(hdr_modules_btn)

        hdr_plugins_btn = make_icon_button("insert-object-symbolic", "Plugins", "Manage Plugins")
        hdr_plugins_btn.connect("clicked", lambda *_: self.open_plugin_manager())
        header.pack_end(hdr_plugins_btn)

        hdr_general_btn = Gtk.Button(
            icon_name="emblem-system-symbolic",
            tooltip_text="General",
        )
        hdr_general_btn.add_css_class("keybay-square-btn")
        hdr_general_btn.connect("clicked", lambda *_: self.open_general_dialog())
        header.pack_end(hdr_general_btn)

        # Full-width top tab bar below HeaderBar so tabs never crowd
        tab_switcher = Adw.InlineViewSwitcher(
            stack=self._stack,
            display_mode=Adw.InlineViewSwitcherDisplayMode.BOTH,
            homogeneous=False,
            halign=Gtk.Align.CENTER,
        )
        tab_bar_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, halign=Gtk.Align.CENTER)
        tab_bar_box.add_css_class("keybay-tab-bar")
        tab_bar_box.append(tab_switcher)

        toolbar = Adw.ToolbarView()
        toolbar.add_top_bar(header)
        toolbar.add_top_bar(tab_bar_box)
        toolbar.set_content(self._stack)
        self._toast_overlay = Adw.ToastOverlay()
        self._toast_overlay.set_child(toolbar)
        self.set_content(self._toast_overlay)

        # Tabs: One tab per pipeline slot (Keymap..Layout)
        self._slot_pages: dict[str, Adw.PreferencesPage] = {}
        self._slot_selector_groups: dict[str, Adw.PreferencesGroup] = {}
        self._slot_selector_rows: dict[str, Adw.ComboRow | None] = {}
        self._slot_schema_groups: dict[str, list[Adw.PreferencesGroup]] = {}

        for slot_key, tab_label, _slot_title, icon_name in SLOTS:
            page = Adw.PreferencesPage()
            sel_grp = Adw.PreferencesGroup(title="Plugin")
            page.add(sel_grp)
            self._stack.add_titled_with_icon(page, slot_key, tab_label, icon_name)
            self._slot_pages[slot_key] = page
            self._slot_selector_groups[slot_key] = sel_grp
            self._slot_selector_rows[slot_key] = None
            self._slot_schema_groups[slot_key] = []

        self._catalog: dict[str, Any] = {}
        self._config: dict[str, Any] = {}
        self._modules: list[dict[str, Any]] = []
        self._live_connected = False

        self.reload_all(trigger_ipc_reload=False)

    def open_module_manager(self, module_slug: str | None = None) -> None:
        if self._manager_win is None or not self._manager_win.get_visible():
            self._manager_win = ModuleManagerWindow(self, initial_module_slug=module_slug)
            self._manager_win.present()
        else:
            self._manager_win.refresh()
            if module_slug:
                self._manager_win.open_module_settings(module_slug)
            self._manager_win.present()

    def open_plugin_manager(self) -> None:
        if self._plugin_mgr_win is None or not self._plugin_mgr_win.get_visible():
            self._plugin_mgr_win = PluginManagerWindow(self)
            self._plugin_mgr_win.present()
        else:
            self._plugin_mgr_win.refresh()
            self._plugin_mgr_win.present()

    def open_general_dialog(self) -> None:
        if self._general_dlg is not None:
            return
        dlg = Adw.PreferencesDialog(
            title="General",
            search_enabled=False,
            content_width=440,
            content_height=420,
        )
        page = Adw.PreferencesPage()

        status_grp = Adw.PreferencesGroup(title="Status")
        status_row = Adw.ActionRow(title="Loading…")
        status_icon = Gtk.Image(icon_name="network-offline-symbolic")
        status_row.add_prefix(status_icon)
        open_dir_btn = make_icon_button("folder-open-symbolic", tooltip="Config Folder")
        open_dir_btn.connect("clicked", self._on_open_config_dir)
        status_row.add_suffix(open_dir_btn)
        status_grp.add(status_row)
        page.add(status_grp)

        page.add(self._build_runtime_group())
        dlg.add(page)

        self._general_dlg = dlg
        self._status_row = status_row
        self._status_icon = status_icon
        self._update_status_row()

        def on_closed(_d: Adw.Dialog) -> None:
            self._general_dlg = None
            self._status_row = None
            self._status_icon = None

        dlg.connect("closed", on_closed)
        dlg.present(self)

    def _on_open_config_dir(self, *_args: Any) -> None:
        self._config_dir.mkdir(parents=True, exist_ok=True)
        (self._config_dir / "plugins").mkdir(parents=True, exist_ok=True)
        subprocess.Popen(["xdg-open", str(self._config_dir)])

    def reload_all(self, trigger_ipc_reload: bool = False) -> None:
        if trigger_ipc_reload:
            try:
                query_control_socket("reload")
            except Exception:
                pass
        try:
            self._catalog, self._live_connected = fetch_catalog(self._config_dir)
            self._last_error = None
        except Exception as exc:
            self._last_error = str(exc)
            self._update_status_row()
            self._show_toast(f"Error: {exc}")
            return
        try:
            self._modules = fetch_modules(self._config_dir)
        except Exception:
            self._modules = []
        self._config = load_config_toml(self._config_path)
        self._rebuild_ui()
        if self._manager_win is not None and self._manager_win.get_visible():
            self._manager_win.refresh()
        if self._plugin_mgr_win is not None and self._plugin_mgr_win.get_visible():
            self._plugin_mgr_win.refresh()

    def _update_status_row(self) -> None:
        if self._status_row is None or self._status_icon is None:
            return
        if self._last_error:
            self._status_icon.set_from_icon_name("network-offline-symbolic")
            self._status_row.set_title("Error")
            self._status_row.set_subtitle(GLib.markup_escape_text(self._last_error))
            return
        status = self._catalog.get("status", {})
        gen = status.get("generation", 0)
        err = status.get("last_reload_error")
        if self._live_connected:
            self._status_icon.set_from_icon_name("network-transmit-receive-symbolic")
            self._status_row.set_title("fcitx5")
        else:
            self._status_icon.set_from_icon_name("network-offline-symbolic")
            self._status_row.set_title("Offline")
        if err:
            self._status_row.set_subtitle(GLib.markup_escape_text(f"Error: {err}"))
        else:
            self._status_row.set_subtitle(f"#{gen}" if self._live_connected else "config.toml")

    def _rebuild_slot_tab(
        self,
        slot_key: str,
        plugins: list[dict[str, Any]],
        by_id: dict[str, dict[str, Any]],
    ) -> None:
        page = self._slot_pages[slot_key]
        sel_grp = self._slot_selector_groups[slot_key]

        old_row = self._slot_selector_rows.get(slot_key)
        if old_row is not None:
            sel_grp.remove(old_row)
            self._slot_selector_rows[slot_key] = None

        for old_schema in self._slot_schema_groups.get(slot_key, []):
            page.remove(old_schema)
        self._slot_schema_groups[slot_key] = []

        slots_cfg = self._config.get("slots", {})
        _sk, tab_label, _st, icon_name = SLOT_BY_KEY[slot_key]
        candidates = [p for p in plugins if slot_key in (p.get("provides") or [])]
        current_id = slots_cfg.get(slot_key, DEFAULT_SLOTS[slot_key])

        row = Adw.ComboRow(title=tab_label)
        row.add_prefix(Gtk.Image(icon_name=icon_name))
        model = Gtk.StringList()
        selected_idx = 0
        for idx, p in enumerate(candidates):
            pid = p["id"]
            pname = p.get("name", pid)
            model.append(f"{pname} ({pid})")
            if pid == current_id:
                selected_idx = idx
        row.set_model(model)
        if candidates:
            row.set_selected(selected_idx)
        row.connect("notify::selected", self._make_slot_changed_cb(slot_key, candidates))

        meta = by_id.get(current_id)
        sel_grp.add(row)
        self._slot_selector_rows[slot_key] = row

        if meta:
            groups = self._build_plugin_groups(meta, scope="slot")
            for grp in groups:
                page.add(grp)
            self._slot_schema_groups[slot_key].extend(groups)

        mw_groups = self._build_middleware_groups(slot_key, plugins, by_id)
        for grp in mw_groups:
            page.add(grp)
        self._slot_schema_groups[slot_key].extend(mw_groups)

    def _build_middleware_groups(
        self,
        slot_key: str,
        plugins: list[dict[str, Any]],
        by_id: dict[str, dict[str, Any]],
    ) -> list[Adw.PreferencesGroup]:
        hook_defs = SLOT_HOOKS.get(slot_key, [])
        mw_cfg = self._config.setdefault("middlewares", {})
        built: list[Adw.PreferencesGroup] = []

        for hook_key, hook_title in hook_defs:
            active_ids: list[str] = list(mw_cfg.get(hook_key) or [])
            candidates = [p for p in plugins if hook_key in (p.get("hooks") or [])]
            unused = [p for p in candidates if p["id"] not in active_ids]
            if not active_ids and not candidates:
                continue

            grp = Adw.PreferencesGroup(title=hook_title)

            if unused:
                pop_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
                pop_box.set_margin_top(6)
                pop_box.set_margin_bottom(6)
                pop_box.set_margin_start(6)
                pop_box.set_margin_end(6)
                pop = Gtk.Popover(child=pop_box)

                for cand in unused:
                    cid = cand["id"]
                    cname = cand.get("name", cid)
                    prio = cand.get("default_priority", 500)
                    item_btn = Gtk.Button()
                    item_btn.add_css_class("flat")
                    row_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
                    lbl = Gtk.Label(label=cname, xalign=0, hexpand=True)
                    prio_lbl = Gtk.Label(label=str(prio))
                    prio_lbl.add_css_class("dim-label")
                    prio_lbl.add_css_class("caption")
                    row_box.append(lbl)
                    row_box.append(prio_lbl)
                    item_btn.set_child(row_box)
                    item_btn.set_tooltip_text(cid)
                    item_btn.connect(
                        "clicked",
                        lambda _b, hk=hook_key, pid=cid, p=pop: (
                            p.popdown(),
                            self._add_middleware(slot_key, hk, pid, by_id),
                        ),
                    )
                    pop_box.append(item_btn)

                add_btn = Gtk.MenuButton(
                    icon_name="list-add-symbolic",
                    popover=pop,
                    tooltip_text="Add Middleware",
                )
                add_btn.add_css_class("flat")
                add_btn.add_css_class("keybay-square-btn")
                grp.set_header_suffix(add_btn)

            if not active_ids:
                empty = Adw.ActionRow(title="None")
                empty.add_prefix(Gtk.Image(icon_name="application-x-addon-symbolic"))
                empty.add_css_class("dim-label")
                grp.add(empty)
            else:
                total = len(active_ids)
                for idx, pid in enumerate(active_ids):
                    pmeta = by_id.get(pid)
                    pname = pmeta.get("name", pid) if pmeta else pid
                    row = Adw.ActionRow(
                        title=GLib.markup_escape_text(pname),
                        subtitle=GLib.markup_escape_text(f"#{idx + 1} · {pid}"),
                    )
                    row.add_prefix(Gtk.Image(icon_name="application-x-addon-symbolic"))

                    actions = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=2)
                    actions.set_valign(Gtk.Align.CENTER)

                    up_btn = make_icon_button("go-up-symbolic", tooltip="Move Up")
                    up_btn.add_css_class("flat")
                    up_btn.add_css_class("keybay-square-btn")
                    up_btn.set_sensitive(idx > 0)
                    up_btn.connect(
                        "clicked",
                        lambda _b, hk=hook_key, i=idx: self._move_middleware(slot_key, hk, i, -1),
                    )
                    actions.append(up_btn)

                    dn_btn = make_icon_button("go-down-symbolic", tooltip="Move Down")
                    dn_btn.add_css_class("flat")
                    dn_btn.add_css_class("keybay-square-btn")
                    dn_btn.set_sensitive(idx + 1 < total)
                    dn_btn.connect(
                        "clicked",
                        lambda _b, hk=hook_key, i=idx: self._move_middleware(slot_key, hk, i, 1),
                    )
                    actions.append(dn_btn)

                    if pmeta:
                        schema = pmeta.get("config_schema") or {}
                        has_opts = any(
                            not is_module_scoped_field(f) for f in (schema.get("fields") or [])
                        ) or any(
                            not is_module_scoped_action(a)
                            for a in (schema.get("custom_actions") or [])
                        )
                        if has_opts:
                            cfg_btn = make_icon_button("emblem-system-symbolic", tooltip="Settings")
                            cfg_btn.add_css_class("flat")
                            cfg_btn.add_css_class("keybay-square-btn")
                            cfg_btn.connect(
                                "clicked",
                                lambda _b, m=pmeta: self._open_middleware_settings_dialog(m),
                            )
                            actions.append(cfg_btn)

                    rem_btn = make_icon_button("user-trash-symbolic", tooltip="Remove")
                    rem_btn.add_css_class("flat")
                    rem_btn.add_css_class("destructive-action")
                    rem_btn.add_css_class("keybay-square-btn")
                    rem_btn.connect(
                        "clicked",
                        lambda _b, hk=hook_key, i=idx: self._remove_middleware(slot_key, hk, i),
                    )
                    actions.append(rem_btn)

                    row.add_suffix(actions)
                    grp.add(row)

            built.append(grp)
        return built

    def _add_middleware(
        self,
        slot_key: str,
        hook_key: str,
        plugin_id: str,
        by_id: dict[str, dict[str, Any]],
    ) -> None:
        mw = self._config.setdefault("middlewares", {})
        cur = list(mw.get(hook_key) or [])
        mw[hook_key] = insert_middleware_sorted(cur, plugin_id, by_id)
        self._save_now()
        GLib.idle_add(self._refresh_after_slot_change, slot_key)
        if self._plugin_mgr_win is not None and self._plugin_mgr_win.get_visible():
            GLib.idle_add(lambda: (self._plugin_mgr_win.refresh(), False)[1])

    def _move_middleware(self, slot_key: str, hook_key: str, idx: int, delta: int) -> None:
        mw = self._config.setdefault("middlewares", {})
        cur = list(mw.get(hook_key) or [])
        target = idx + delta
        if 0 <= idx < len(cur) and 0 <= target < len(cur):
            cur[idx], cur[target] = cur[target], cur[idx]
            mw[hook_key] = cur
            self._save_now()
            GLib.idle_add(self._refresh_after_slot_change, slot_key)

    def _remove_middleware(self, slot_key: str, hook_key: str, idx: int) -> None:
        mw = self._config.setdefault("middlewares", {})
        cur = list(mw.get(hook_key) or [])
        if 0 <= idx < len(cur):
            cur.pop(idx)
            mw[hook_key] = cur
            self._save_now()
            GLib.idle_add(self._refresh_after_slot_change, slot_key)
            if self._plugin_mgr_win is not None and self._plugin_mgr_win.get_visible():
                GLib.idle_add(lambda: (self._plugin_mgr_win.refresh(), False)[1])

    def _open_middleware_settings_dialog(
        self,
        meta: dict[str, Any],
        parent: Gtk.Window | None = None,
    ) -> None:
        title = meta.get("name") or meta.get("id") or "Middleware"
        dlg = Adw.PreferencesDialog(
            title=title,
            search_enabled=False,
            content_width=440,
            content_height=380,
        )
        page = Adw.PreferencesPage()
        for grp in self._build_plugin_groups(meta, scope="slot"):
            page.add(grp)
        dlg.add(page)
        dlg.present(parent or self)

    def _rebuild_ui(self) -> None:
        self._rebuilding = True
        try:
            self._update_status_row()

            plugins = self._catalog.get("plugins", [])
            by_id = {p["id"]: p for p in plugins}

            for slot_key, _tl, _st, _ic in SLOTS:
                self._rebuild_slot_tab(slot_key, plugins, by_id)
        finally:
            self._rebuilding = False

    def _make_slot_changed_cb(self, slot_key: str, candidates: list[dict[str, Any]]) -> Any:
        def on_selected(combo: Adw.ComboRow, _param: Any) -> None:
            if self._rebuilding:
                return
            idx = combo.get_selected()
            if idx < 0 or idx >= len(candidates):
                return
            new_id = candidates[idx]["id"]
            if self._config["slots"].get(slot_key) == new_id:
                return
            self._config["slots"][slot_key] = new_id
            self._save_now()
            GLib.idle_add(self._refresh_after_slot_change, slot_key)

        return on_selected

    def _refresh_after_slot_change(self, slot_key: str) -> bool:
        self._rebuilding = True
        try:
            plugins = self._catalog.get("plugins", [])
            by_id = {p["id"]: p for p in plugins}
            self._rebuild_slot_tab(slot_key, plugins, by_id)
        finally:
            self._rebuilding = False
        GLib.timeout_add(120, self._poll_live_status_once)
        return False

    def _poll_live_status_once(self) -> bool:
        live = query_control_socket("status")
        if live is not None:
            self._catalog["status"] = live
            self._live_connected = True
            self._update_status_row()
        return False

    def _schedule_save(self) -> None:
        if self._save_timer_id is not None:
            GLib.source_remove(self._save_timer_id)
        self._save_timer_id = GLib.timeout_add(150, self._flush_save)

    def _flush_save(self) -> bool:
        self._save_timer_id = None
        self._save_now()
        return False

    def _save_now(self) -> None:
        if self._rebuilding:
            return
        save_config_toml(self._config_path, self._config)
        GLib.timeout_add(140, self._poll_live_status_once)

    def _get_plugin_val(self, plugin_id: str, key: str, default: Any) -> Any:
        return self._config.get("plugins", {}).get(plugin_id, {}).get(key, default)

    def _set_plugin_val(self, plugin_id: str, key: str, val: Any) -> None:
        self._config.setdefault("plugins", {}).setdefault(plugin_id, {})[key] = val
        self._schedule_save()

    def _show_toast(self, message: str) -> None:
        self._toast_overlay.add_toast(Adw.Toast(title=message))

    def _trigger_custom_action(
        self,
        btn: Gtk.Button,
        plugin_id: str,
        act: dict[str, Any],
        toast_fn: Any = None,
    ) -> None:
        action_id = act["id"]
        label = act.get("label", action_id)
        toast = toast_fn or self._show_toast
        btn.set_sensitive(False)

        def worker() -> None:
            try:
                res = run_custom_action(self._config_dir, plugin_id, action_id)
                msg = res.get("message") or f"{label}: Done"
                GLib.idle_add(on_done, msg, None)
            except Exception as exc:
                GLib.idle_add(on_done, None, str(exc))

        def on_done(msg: str | None, err: str | None) -> bool:
            btn.set_sensitive(True)
            if err:
                toast(f"{label}: {err}")
            else:
                toast(msg or f"{label}: Done")
            return False

        threading.Thread(target=worker, daemon=True).start()

    def _build_plugin_groups(
        self,
        meta: dict[str, Any],
        scope: str = "slot",
        parent_win: Gtk.Window | None = None,
        toast_fn: Any = None,
    ) -> list[Adw.PreferencesGroup]:
        schema = meta.get("config_schema") or {}
        plugin_id = schema.get("plugin_id") or meta["id"]
        all_fields = schema.get("fields") or []
        all_actions = schema.get("custom_actions") or []

        if scope == "module":
            fields = [f for f in all_fields if is_module_scoped_field(f)]
            custom_actions = [a for a in all_actions if is_module_scoped_action(a)]
            if not fields and not custom_actions:
                return []
        else:
            fields = [f for f in all_fields if not is_module_scoped_field(f)]
            custom_actions = [a for a in all_actions if not is_module_scoped_action(a)]
            if not fields and not custom_actions:
                grp = Adw.PreferencesGroup()
                empty_row = Adw.ActionRow(title="No Settings")
                empty_row.add_prefix(Gtk.Image(icon_name="preferences-other-symbolic"))
                grp.add(empty_row)
                return [grp]

        groups: list[Adw.PreferencesGroup] = []
        bucket_map: dict[str, Adw.PreferencesGroup] = {}
        for raw_field in fields:
            cat, clean_field = split_field_category(raw_field)
            key_name = cat or "__default__"
            grp = bucket_map.get(key_name)
            if grp is None:
                title = CATEGORY_LABELS[cat][0] if (cat and cat in CATEGORY_LABELS) else (cat or "Settings")
                grp = Adw.PreferencesGroup(title=GLib.markup_escape_text(title))
                bucket_map[key_name] = grp
                groups.append(grp)
            grp.add(self._build_field_row(plugin_id, clean_field, cat=cat, parent_win=parent_win))

        if custom_actions:
            tools_grp = Adw.PreferencesGroup(title="Tools")
            for act in custom_actions:
                act_id = act["id"]
                act_row = Adw.ActionRow(title=GLib.markup_escape_text(act.get("label", act_id)))
                act_row.add_prefix(Gtk.Image(icon_name=icon_for_action(act_id)))
                if act.get("description"):
                    act_row.set_tooltip_text(act["description"])
                is_open = "dialog" in act_id or "tool" in act_id or "open_" in act_id or "edit_" in act_id
                btn = make_icon_button(
                    "go-next-symbolic" if is_open else "media-playback-start-symbolic",
                    "Open" if is_open else "Run",
                )
                btn.connect(
                    "clicked",
                    lambda b, pid=plugin_id, a=act: self._trigger_custom_action(b, pid, a, toast_fn=toast_fn),
                )
                act_row.add_suffix(btn)
                tools_grp.add(act_row)
            groups.append(tools_grp)

        return groups

    def _build_field_row(
        self,
        plugin_id: str,
        field: dict[str, Any],
        cat: str | None = None,
        parent_win: Gtk.Window | None = None,
    ) -> Gtk.Widget:
        key = field["key"]
        label = GLib.markup_escape_text(field.get("label", key))
        desc = field.get("description") or ""
        spec = field["spec"]
        kind = spec["kind"]
        prefix_icon = icon_for_field(field, cat=cat)
        win = parent_win or self

        if kind == "toggle":
            cur = bool(self._get_plugin_val(plugin_id, key, spec["default"]))
            row = Adw.SwitchRow(title=label)
            row.add_prefix(Gtk.Image(icon_name=prefix_icon))
            if desc:
                row.set_tooltip_text(desc)
            row.set_active(cur)
            row.connect("notify::active", lambda r, _: self._set_plugin_val(plugin_id, key, r.get_active()))
            return row

        if kind == "int_range":
            cur = int(self._get_plugin_val(plugin_id, key, spec["default"]))
            adj = Gtk.Adjustment(
                value=cur,
                lower=float(spec["min"]),
                upper=float(spec["max"]),
                step_increment=float(spec.get("step", 1)),
                page_increment=float(spec.get("step", 1) * 5),
            )
            row = Adw.SpinRow(title=label, adjustment=adj, digits=0)
            row.add_prefix(Gtk.Image(icon_name=prefix_icon))
            if desc:
                row.set_tooltip_text(desc)
            row.connect("notify::value", lambda r, _: self._set_plugin_val(plugin_id, key, int(round(r.get_value()))))
            return row

        if kind == "float_range":
            cur = float(self._get_plugin_val(plugin_id, key, spec["default"]))
            adj = Gtk.Adjustment(
                value=cur,
                lower=float(spec["min"]),
                upper=float(spec["max"]),
                step_increment=float(spec.get("step", 0.1)),
                page_increment=float(spec.get("step", 0.1) * 5),
            )
            row = Adw.SpinRow(title=label, adjustment=adj, digits=2)
            row.add_prefix(Gtk.Image(icon_name=prefix_icon))
            if desc:
                row.set_tooltip_text(desc)
            row.connect("notify::value", lambda r, _: self._set_plugin_val(plugin_id, key, float(r.get_value())))
            return row

        if kind == "select":
            options = spec.get("options", [])
            cur = str(self._get_plugin_val(plugin_id, key, spec["default"]))
            row = Adw.ComboRow(title=label)
            row.add_prefix(Gtk.Image(icon_name=prefix_icon))
            if desc:
                row.set_tooltip_text(desc)
            model = Gtk.StringList()
            sel = 0
            for i, opt in enumerate(options):
                model.append(opt["label"])
                if opt["value"] == cur:
                    sel = i
            row.set_model(model)
            if options:
                row.set_selected(sel)

            def on_sel(r: Adw.ComboRow, _p: Any) -> None:
                idx = r.get_selected()
                if 0 <= idx < len(options):
                    self._set_plugin_val(plugin_id, key, options[idx]["value"])

            row.connect("notify::selected", on_sel)
            return row

        if kind == "file_path":
            cur = str(self._get_plugin_val(plugin_id, key, spec["default"]))
            row = Adw.ActionRow(title=label, subtitle=GLib.markup_escape_text(cur or "None"))
            row.add_prefix(Gtk.Image(icon_name="folder-open-symbolic"))
            if desc:
                row.set_tooltip_text(desc)
            pick_btn = make_icon_button("folder-open-symbolic", "Select")

            def on_pick(_btn: Gtk.Button) -> None:
                dlg = Gtk.FileDialog(title=field.get("label", key))

                def done(d: Gtk.FileDialog, res: Gio.AsyncResult) -> None:
                    try:
                        f = d.open_finish(res)
                        if f and f.get_path():
                            p = f.get_path()
                            row.set_subtitle(GLib.markup_escape_text(p))
                            self._set_plugin_val(plugin_id, key, p)
                    except GLib.Error:
                        pass

                dlg.open(win, None, done)

            pick_btn.connect("clicked", on_pick)
            row.add_suffix(pick_btn)
            return row

        if kind == "keybind":
            cur = str(self._get_plugin_val(plugin_id, key, spec["default"]))
            row = Adw.EntryRow(title=label)
            row.set_text(cur)
            if desc:
                row.set_tooltip_text(desc)
            row.connect("changed", lambda r: self._set_plugin_val(plugin_id, key, r.get_text()))

            cap_btn = make_icon_button("input-keyboard-symbolic", "Key", "Capture Key")

            def on_capture(_btn: Gtk.Button) -> None:
                dlg = KeyCaptureDialog(
                    win,
                    field.get("label", key),
                    row.get_text(),
                    lambda new_val: row.set_text(new_val),
                )
                dlg.present()

            cap_btn.connect("clicked", on_capture)
            row.add_suffix(cap_btn)
            return row

        # text (fallback)
        cur = str(self._get_plugin_val(plugin_id, key, spec.get("default", "")))
        row = Adw.EntryRow(title=label)
        row.set_text(cur)
        if desc:
            row.set_tooltip_text(desc)
        row.connect("changed", lambda r: self._set_plugin_val(plugin_id, key, r.get_text()))
        return row

    def _build_runtime_group(self) -> Adw.PreferencesGroup:
        rt = self._config.setdefault("runtime", {})
        grp = Adw.PreferencesGroup(title="Runtime")

        init_options = [
            ("ime_on", "IME On"),
            ("direct", "Direct"),
        ]
        cur_init = str(rt.get("initial_ime_state", "ime_on")).lower()
        init_row = Adw.ComboRow(title="Initial Mode")
        init_row.add_prefix(Gtk.Image(icon_name="input-keyboard-symbolic"))
        init_model = Gtk.StringList()
        init_sel = 0
        for i, (val, lbl) in enumerate(init_options):
            init_model.append(lbl)
            if val == cur_init:
                init_sel = i
        init_row.set_model(init_model)
        init_row.set_selected(init_sel)

        def on_init_mode(r: Adw.ComboRow, _p: Any) -> None:
            idx = r.get_selected()
            if 0 <= idx < len(init_options):
                self._config.setdefault("runtime", {})["initial_ime_state"] = init_options[idx][0]
                self._schedule_save()

        init_row.connect("notify::selected", on_init_mode)
        grp.add(init_row)

        log_row = Adw.SwitchRow(title="Session Log")
        log_row.add_prefix(Gtk.Image(icon_name="document-save-symbolic"))
        log_row.set_tooltip_text("~/.local/share/keybay/logs/session.jsonl")
        log_row.set_active(bool(rt.get("log_session_jsonl", False)))

        def on_log(r: Adw.SwitchRow, _p: Any) -> None:
            self._config.setdefault("runtime", {})["log_session_jsonl"] = r.get_active()
            self._schedule_save()

        log_row.connect("notify::active", on_log)
        grp.add(log_row)

        timeout_adj = Gtk.Adjustment(
            value=float(rt.get("wasm_timeout_ms", 50)),
            lower=10.0,
            upper=1000.0,
            step_increment=10.0,
            page_increment=50.0,
        )
        timeout_row = Adw.SpinRow(title="Wasm Timeout (ms)", adjustment=timeout_adj, digits=0)
        timeout_row.add_prefix(Gtk.Image(icon_name="preferences-system-time-symbolic"))

        def on_timeout(r: Adw.SpinRow, _p: Any) -> None:
            self._config.setdefault("runtime", {})["wasm_timeout_ms"] = int(round(r.get_value()))
            self._schedule_save()

        timeout_row.connect("notify::value", on_timeout)
        grp.add(timeout_row)

        return grp


class KeybaySettingsApp(Adw.Application):
    def __init__(self, config_dir: Path) -> None:
        super().__init__(application_id="dev.keybay.Settings")
        self._config_dir = config_dir

    def do_startup(self) -> None:
        Adw.Application.do_startup(self)
        Gtk.Window.set_default_icon_name("dev.keybay.Settings")

    def do_activate(self) -> None:
        win = self.props.active_window
        if not win:
            win = KeybaySettingsWindow(self, self._config_dir)
        win.present()


def main() -> int:
    if "--help" in sys.argv or "-h" in sys.argv:
        print("Usage: keybay-settings [--config-dir DIR] [--test-smoke]")
        return 0

    cfg_dir = get_config_dir()
    if "--config-dir" in sys.argv:
        idx = sys.argv.index("--config-dir")
        if idx + 1 < len(sys.argv):
            cfg_dir = Path(sys.argv[idx + 1])

    if "--test-smoke" in sys.argv:
        cat, _ = fetch_catalog(cfg_dir)
        assert len(cat.get("plugins", [])) >= 5, "expected built-in plugins in catalog"
        cfg = load_config_toml(cfg_dir / "config.toml")
        toml_str = dump_config_toml(cfg)
        reparsed = tomllib.loads(toml_str)
        assert reparsed["slots"] == cfg["slots"]
        print(f"keybay-settings smoke OK: {len(cat['plugins'])} plugins discovered")
        return 0

    app = KeybaySettingsApp(cfg_dir)
    return app.run(None)


if __name__ == "__main__":
    raise SystemExit(main())
