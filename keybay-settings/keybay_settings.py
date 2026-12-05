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
from pathlib import Path
from typing import Any

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, GLib, Gtk  # noqa: E402


SLOTS: list[tuple[str, str, str, str, str]] = [
    ("keymap", "Keymap", "Keymap", "Physical keybindings, IME On/Off, SandS, and shortcuts", "input-keyboard-symbolic"),
    ("preedit", "Preedit", "Preedit", "Romaji / kana preedit buffer handling", "document-edit-symbolic"),
    ("segmenter", "Segmenter", "Segmenter", "Phrase and clause segmentation", "edit-cut-symbolic"),
    ("converter", "Converter", "Converter", "Conversion backend, candidates, neural/AI ranking, and learning", "system-search-symbolic"),
    ("layout", "Layout", "Layout", "Candidate list orientation, page labels, and cursor Aux display", "view-list-symbolic"),
]

DEFAULT_SLOTS: dict[str, str] = {
    "keymap": "builtin.keymap-default",
    "preedit": "builtin.preedit-romaji",
    "segmenter": "builtin.segmenter-basic",
    "converter": "builtin.converter-basic",
    "layout": "builtin.layout-dynamic",
}


def get_config_dir() -> Path:
    xdg = os.environ.get("XDG_CONFIG_HOME")
    base = Path(xdg) if xdg else Path.home() / ".config"
    return base / "keybay"


def get_control_socket_path() -> Path:
    uid = os.getuid()
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR")
    base = Path(runtime_dir) if runtime_dir else Path("/tmp")
    return base / f"keybay.{uid}.sock"


def query_control_socket(cmd: str, payload: dict[str, Any] | None = None, timeout_sec: float = 1.5) -> dict[str, Any] | None:
    sock_path = get_control_socket_path()
    if not sock_path.exists():
        return None
    req = {"cmd": cmd}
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
                if b"\n" in data:
                    break
            raw = b"".join(chunks).decode("utf-8").splitlines()[0]
            resp = json.loads(raw)
            if resp.get("status") == "ok":
                return resp.get("data")
            if resp.get("status") == "err":
                raise RuntimeError(resp.get("message") or "IPC error")
    except OSError:
        return None
    return None


def find_keybayctl() -> str:
    local = Path.home() / ".local/bin/keybayctl"
    if local.is_file():
        return str(local)
    which = shutil.which("keybayctl")
    if which:
        return which
    repo_rel = Path(__file__).resolve().parent.parent / "target/release/keybayctl"
    if repo_rel.is_file():
        return str(repo_rel)
    return "keybayctl"


def fetch_catalog(config_dir: Path) -> tuple[dict[str, Any], bool]:
    try:
        live = query_control_socket("catalog")
        if live is not None:
            return live, True
    except Exception:
        pass
    ctl = find_keybayctl()
    out = subprocess.check_output(
        [ctl, "--config-dir", str(config_dir), "catalog"],
        text=True,
        stderr=subprocess.PIPE,
    )
    return json.loads(out), False


def fetch_modules(config_dir: Path) -> list[dict[str, Any]]:
    try:
        live = query_control_socket("list_modules")
        if isinstance(live, list):
            return live
    except Exception:
        pass
    ctl = find_keybayctl()
    out = subprocess.check_output(
        [ctl, "--config-dir", str(config_dir), "modules"],
        text=True,
        stderr=subprocess.PIPE,
    )
    data = json.loads(out)
    return data if isinstance(data, list) else []


def run_import_module(config_dir: Path, source: str) -> dict[str, Any]:
    live = query_control_socket("import_module", {"source": source}, timeout_sec=180.0)
    if live is not None:
        return live
    ctl = find_keybayctl()
    proc = subprocess.run(
        [ctl, "--config-dir", str(config_dir), "import", source],
        text=True,
        capture_output=True,
    )
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or proc.stdout).strip() or "import failed")
    return json.loads(proc.stdout)


def run_remove_module(config_dir: Path, name: str) -> None:
    live = query_control_socket("remove_module", {"name": name}, timeout_sec=10.0)
    if live is not None:
        return
    ctl = find_keybayctl()
    proc = subprocess.run(
        [ctl, "--config-dir", str(config_dir), "remove", name],
        text=True,
        capture_output=True,
    )
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or proc.stdout).strip() or "remove failed")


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
            "runtime": {"log_session_jsonl": False, "wasm_timeout_ms": 50},
            "plugins": {},
        }
    with config_path.open("rb") as f:
        data = tomllib.load(f)
    raw_slots = data.get("slots", {})
    if not isinstance(raw_slots, dict):
        raw_slots = {}
    data["slots"] = {k: raw_slots.get(k, v) for k, v in DEFAULT_SLOTS.items()}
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
    if name in ("Shift_L", "Shift_R", "Control_L", "Control_R", "Alt_L", "Alt_R", "Super_L", "Super_R", "Meta_L", "Meta_R"):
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


class KeyCaptureDialog(Adw.Window):
    def __init__(self, parent: Gtk.Window, field_label: str, existing: str, on_apply: Any) -> None:
        super().__init__(transient_for=parent, modal=True, title="Capture Keybinding")
        self.set_default_size(380, 200)
        self._existing = existing.strip()
        self._on_apply = on_apply
        self._captured: str = ""
        self._shift_down = False
        self._other_key = False

        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        box.set_margin_top(16)
        box.set_margin_bottom(16)
        box.set_margin_start(16)
        box.set_margin_end(16)

        header = Adw.HeaderBar()
        toolbar = Adw.ToolbarView()
        toolbar.add_top_bar(header)
        toolbar.set_content(box)
        self.set_content(toolbar)

        title_lbl = Gtk.Label(label=f'Press a key combination for "{field_label}"')
        title_lbl.set_wrap(True)
        box.append(title_lbl)

        self._preview = Gtk.Label(label="(Waiting… single Shift tap is also detected)")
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


class KeybaySettingsWindow(Adw.ApplicationWindow):
    def __init__(self, app: Adw.Application, config_dir: Path) -> None:
        super().__init__(application=app, title="Keybay Settings")
        self.set_default_size(860, 780)

        self._config_dir = config_dir
        self._config_path = config_dir / "config.toml"
        self._save_timer_id: int | None = None
        self._rebuilding = False

        self._stack = Adw.ViewStack()
        switcher = Adw.ViewSwitcher(
            stack=self._stack,
            policy=Adw.ViewSwitcherPolicy.WIDE,
        )

        header = Adw.HeaderBar()
        header.set_title_widget(switcher)

        hdr_reload_btn = Gtk.Button(
            icon_name="view-refresh-symbolic",
            tooltip_text="Reload (IPC Reload)",
        )
        hdr_reload_btn.connect("clicked", lambda *_: self.reload_all(trigger_ipc_reload=True))
        header.pack_end(hdr_reload_btn)

        toolbar = Adw.ToolbarView()
        toolbar.add_top_bar(header)
        toolbar.set_content(self._stack)
        self._toast_overlay = Adw.ToastOverlay()
        self._toast_overlay.set_child(toolbar)
        self.set_content(self._toast_overlay)

        # Tab 0: Overview (status, active slot summary, runtime)
        self._overview_page = Adw.PreferencesPage()
        self._stack.add_titled_with_icon(
            self._overview_page,
            "overview",
            "General",
            "preferences-system-symbolic",
        )

        self._status_group = Adw.PreferencesGroup(title="Connection Status")
        self._status_row = Adw.ActionRow(title="Keybay Core Status", subtitle="Loading…")
        reload_btn = Gtk.Button(label="Reload")
        reload_btn.set_valign(Gtk.Align.CENTER)
        reload_btn.connect("clicked", lambda *_: self.reload_all(trigger_ipc_reload=True))
        self._status_row.add_suffix(reload_btn)

        open_dir_btn = Gtk.Button(label="Config Folder")
        open_dir_btn.set_valign(Gtk.Align.CENTER)
        open_dir_btn.connect("clicked", self._on_open_config_dir)
        self._status_row.add_suffix(open_dir_btn)
        self._status_group.add(self._status_row)
        self._overview_page.add(self._status_group)

        self._summary_group = Adw.PreferencesGroup(
            title="Active 5-Slot Pipeline",
            description="Select each module tab at the top to swap plugins and edit their settings",
        )
        self._overview_page.add(self._summary_group)
        self._summary_rows: list[Adw.ActionRow] = []

        self._modules_group = Adw.PreferencesGroup(
            title="Modules (Git Import)",
            description="Import external modules from a Git URL (https://..., git@...) or a local Git/module folder",
        )
        self._overview_page.add(self._modules_group)
        self._import_row = Adw.EntryRow(title="Git URL or Local Folder")
        browse_btn = Gtk.Button(label="Browse…")
        browse_btn.set_valign(Gtk.Align.CENTER)
        browse_btn.connect("clicked", self._on_browse_module_folder)
        self._import_row.add_suffix(browse_btn)

        self._import_btn = Gtk.Button(label="Import")
        self._import_btn.add_css_class("suggested-action")
        self._import_btn.set_valign(Gtk.Align.CENTER)
        self._import_btn.connect("clicked", lambda *_: self._start_import(self._import_row.get_text()))
        self._import_row.add_suffix(self._import_btn)
        self._modules_group.add(self._import_row)

        self._import_status_row = Adw.ActionRow(
            title="Module Import Status",
            subtitle="Ready",
        )
        self._modules_group.add(self._import_status_row)
        self._module_rows: list[Adw.ActionRow] = []
        self._modules: list[dict[str, Any]] = []

        self._runtime_group: Adw.PreferencesGroup | None = None

        # Tabs 1..5: One dedicated tab per module slot (selector + schema card)
        self._slot_pages: dict[str, Adw.PreferencesPage] = {}
        self._slot_selector_groups: dict[str, Adw.PreferencesGroup] = {}
        self._slot_selector_rows: dict[str, Adw.ComboRow | None] = {}
        self._slot_schema_groups: dict[str, list[Adw.PreferencesGroup]] = {}

        for slot_key, tab_label, _slot_title, slot_desc, icon_name in SLOTS:
            page = Adw.PreferencesPage()
            sel_grp = Adw.PreferencesGroup(
                title="Active Module",
                description=slot_desc,
            )
            page.add(sel_grp)
            self._stack.add_titled_with_icon(page, slot_key, tab_label, icon_name)
            self._slot_pages[slot_key] = page
            self._slot_selector_groups[slot_key] = sel_grp
            self._slot_selector_rows[slot_key] = None
            self._slot_schema_groups[slot_key] = []

        self._catalog: dict[str, Any] = {}
        self._config: dict[str, Any] = {}
        self._live_connected = False

        self.reload_all(trigger_ipc_reload=False)

    def _on_open_config_dir(self, *_args: Any) -> None:
        self._config_dir.mkdir(parents=True, exist_ok=True)
        (self._config_dir / "plugins").mkdir(parents=True, exist_ok=True)
        subprocess.Popen(["xdg-open", str(self._config_dir)])

    def _on_browse_module_folder(self, *_args: Any) -> None:
        dlg = Gtk.FileDialog(title="Select Local Git / Module Folder")

        def done(d: Gtk.FileDialog, res: Gio.AsyncResult) -> None:
            try:
                f = d.select_folder_finish(res)
                if f and f.get_path():
                    self._import_row.set_text(f.get_path())
            except GLib.Error:
                pass

        dlg.select_folder(self, None, done)

    def _start_import(self, source: str) -> None:
        src = source.strip()
        if not src:
            self._import_status_row.set_subtitle("Enter a Git URL or select a local folder first")
            return
        self._import_btn.set_sensitive(False)
        self._import_status_row.set_subtitle(f"Importing & building {src}…")

        def worker() -> None:
            try:
                rec = run_import_module(self._config_dir, src)
                GLib.idle_add(self._on_import_finished, rec.get("slug", src), None)
            except Exception as exc:
                GLib.idle_add(self._on_import_finished, None, str(exc))

        threading.Thread(target=worker, daemon=True).start()

    def _on_import_finished(self, slug: str | None, err: str | None) -> bool:
        self._import_btn.set_sensitive(True)
        if err:
            self._import_status_row.set_subtitle(f"Import failed: {err}")
        else:
            self._import_status_row.set_subtitle(f"Imported '{slug}' successfully")
            self._import_row.set_text("")
            self.reload_all(trigger_ipc_reload=False)
        return False

    def _on_remove_module(self, slug: str) -> None:
        try:
            run_remove_module(self._config_dir, slug)
            self._import_status_row.set_subtitle(f"Removed '{slug}'")
            self.reload_all(trigger_ipc_reload=False)
        except Exception as exc:
            self._import_status_row.set_subtitle(f"Remove failed: {exc}")

    def reload_all(self, trigger_ipc_reload: bool = False) -> None:
        if trigger_ipc_reload:
            try:
                query_control_socket("reload")
            except Exception:
                pass
        try:
            self._catalog, self._live_connected = fetch_catalog(self._config_dir)
        except Exception as exc:
            self._status_row.set_subtitle(f"Failed to load catalog: {exc}")
            return
        try:
            self._modules = fetch_modules(self._config_dir)
        except Exception:
            self._modules = []
        self._config = load_config_toml(self._config_path)
        self._rebuild_ui()

    def _update_status_row(self) -> None:
        status = self._catalog.get("status", {})
        gen = status.get("generation", 0)
        err = status.get("last_reload_error")
        mode_lbl = "Live connected to fcitx5" if self._live_connected else "Offline (changes saved to config.toml)"
        if err:
            self._status_row.set_subtitle(f"{mode_lbl} • Reload error: {err}")
        else:
            self._status_row.set_subtitle(f"{mode_lbl} • Generation #{gen}")

    def _rebuild_overview_summary(self, by_id: dict[str, dict[str, Any]]) -> None:
        for row in self._summary_rows:
            self._summary_group.remove(row)
        self._summary_rows.clear()

        slots_cfg = self._config.get("slots", {})
        for slot_key, tab_label, slot_title, _slot_desc, _icon_name in SLOTS:
            pid = slots_cfg.get(slot_key, DEFAULT_SLOTS[slot_key])
            meta = by_id.get(pid)
            pname = meta.get("name", pid) if meta else pid
            row = Adw.ActionRow(
                title=slot_title,
                subtitle=GLib.markup_escape_text(f"{pname} ({pid})"),
            )
            jump_btn = Gtk.Button(label=f"Open {tab_label}")
            jump_btn.set_valign(Gtk.Align.CENTER)
            jump_btn.connect("clicked", lambda _b, sk=slot_key: self._stack.set_visible_child_name(sk))
            row.add_suffix(jump_btn)
            self._summary_group.add(row)
            self._summary_rows.append(row)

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
        slot_title = next(st for sk, _tl, st, _sd, _ic in SLOTS if sk == slot_key)
        candidates = [p for p in plugins if slot_key in (p.get("provides") or [])]
        current_id = slots_cfg.get(slot_key, DEFAULT_SLOTS[slot_key])

        row = Adw.ComboRow(title=slot_title, subtitle="Choose plugin active in this slot")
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
        sel_grp.add(row)
        self._slot_selector_rows[slot_key] = row

        meta = by_id.get(current_id)
        if meta:
            groups = self._build_plugin_groups(meta)
            for grp in groups:
                page.add(grp)
            self._slot_schema_groups[slot_key] = groups

    def _rebuild_ui(self) -> None:
        self._rebuilding = True
        try:
            self._update_status_row()

            plugins = self._catalog.get("plugins", [])
            by_id = {p["id"]: p for p in plugins}

            self._rebuild_overview_summary(by_id)
            self._rebuild_modules_group()

            if self._runtime_group is not None:
                self._overview_page.remove(self._runtime_group)
                self._runtime_group = None
            self._runtime_group = self._build_runtime_group()
            self._overview_page.add(self._runtime_group)

            for slot_key, _tl, _st, _sd, _ic in SLOTS:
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
            self._rebuild_overview_summary(by_id)
        finally:
            self._rebuilding = False
        GLib.timeout_add(120, self._poll_live_status_once)
        return False

    def _rebuild_modules_group(self) -> None:
        for row in self._module_rows:
            self._modules_group.remove(row)
        self._module_rows.clear()

        if not self._modules:
            row = Adw.ActionRow(
                title="No external modules imported",
                subtitle="Built-in fallback plugins are active; import Mozc, Hazkey, or any Git module above",
            )
            self._modules_group.add(row)
            self._module_rows.append(row)
            return

        for m in self._modules:
            slug = m.get("slug", "module")
            manifest = m.get("manifest") or {}
            title = manifest.get("name") or slug
            src = m.get("source", "")
            row = Adw.ActionRow(
                title=GLib.markup_escape_text(f"{title} [{slug}]"),
                subtitle=GLib.markup_escape_text(src),
            )
            upd_btn = Gtk.Button(label="Update")
            upd_btn.set_valign(Gtk.Align.CENTER)
            upd_btn.connect("clicked", lambda _b, s=src: self._start_import(s))
            row.add_suffix(upd_btn)

            rem_btn = Gtk.Button(label="Remove")
            rem_btn.add_css_class("destructive-action")
            rem_btn.set_valign(Gtk.Align.CENTER)
            rem_btn.connect("clicked", lambda _b, sl=slug: self._on_remove_module(sl))
            row.add_suffix(rem_btn)
            self._modules_group.add(row)
            self._module_rows.append(row)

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
        GLib.timeout_add(120, self._poll_live_status_once)
        return False

    def _save_now(self) -> None:
        try:
            save_config_toml(self._config_path, self._config)
        except Exception as exc:
            self._status_row.set_subtitle(f"Save failed: {exc}")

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
    ) -> None:
        action_id = act["id"]
        label = act.get("label", action_id)
        orig_label = btn.get_label()
        btn.set_sensitive(False)
        btn.set_label("Working…")

        def worker() -> None:
            try:
                res = run_custom_action(self._config_dir, plugin_id, action_id)
                msg = res.get("message") or f"{label}: completed"
                GLib.idle_add(on_done, msg, None)
            except Exception as exc:
                GLib.idle_add(on_done, None, str(exc))

        def on_done(msg: str | None, err: str | None) -> bool:
            btn.set_sensitive(True)
            btn.set_label(orig_label)
            if err:
                self._show_toast(f"{label} failed: {err}")
            else:
                self._show_toast(msg or f"{label} completed")
            return False

        threading.Thread(target=worker, daemon=True).start()

    @staticmethod
    def _split_field_category(field: dict[str, Any]) -> tuple[str | None, dict[str, Any]]:
        desc = field.get("description") or ""
        if desc.startswith("[") and "]" in desc:
            end = desc.index("]")
            cat = desc[1:end].strip()
            rest = desc[end + 1 :].lstrip()
            cloned = dict(field)
            cloned["description"] = rest
            return (cat or None), cloned
        return None, field

    def _build_plugin_groups(self, meta: dict[str, Any]) -> list[Adw.PreferencesGroup]:
        schema = meta.get("config_schema") or {}
        plugin_id = schema.get("plugin_id") or meta["id"]
        base_title = schema.get("display_name") or meta.get("name") or plugin_id
        base_desc = schema.get("description") or ""

        fields = schema.get("fields") or []
        custom_actions = schema.get("custom_actions") or []
        if not fields and not custom_actions:
            grp = Adw.PreferencesGroup(title=GLib.markup_escape_text(base_title))
            if base_desc:
                grp.set_description(GLib.markup_escape_text(base_desc))
            empty_row = Adw.ActionRow(
                title=f"{meta.get('name', plugin_id)}",
                subtitle="No additional settings for this module",
            )
            grp.add(empty_row)
            return [grp]

        groups: list[Adw.PreferencesGroup] = []
        bucket_map: dict[str, Adw.PreferencesGroup] = {}
        for raw_field in fields:
            cat, clean_field = self._split_field_category(raw_field)
            key_name = cat or "__default__"
            grp = bucket_map.get(key_name)
            if grp is None:
                title = f"{base_title} — {cat}" if cat else base_title
                grp = Adw.PreferencesGroup(title=GLib.markup_escape_text(title))
                if not groups and base_desc:
                    grp.set_description(GLib.markup_escape_text(base_desc))
                bucket_map[key_name] = grp
                groups.append(grp)
            grp.add(self._build_field_row(plugin_id, clean_field))

        if custom_actions:
            tools_grp = Adw.PreferencesGroup(
                title=GLib.markup_escape_text(f"{base_title} — Tools & Maintenance"),
                description="Live backend dialogs, cache/history maintenance, and server synchronization",
            )
            for act in custom_actions:
                act_row = Adw.ActionRow(
                    title=GLib.markup_escape_text(act.get("label", act["id"])),
                    subtitle=GLib.markup_escape_text(act.get("description") or ""),
                )
                act_id = act["id"]
                btn_lbl = "Open" if ("dialog" in act_id or "tool" in act_id or "open_" in act_id) else "Run"
                btn = Gtk.Button(label=btn_lbl)
                btn.set_valign(Gtk.Align.CENTER)
                btn.connect("clicked", lambda b, pid=plugin_id, a=act: self._trigger_custom_action(b, pid, a))
                act_row.add_suffix(btn)
                tools_grp.add(act_row)
            groups.append(tools_grp)

        return groups

    def _build_field_row(self, plugin_id: str, field: dict[str, Any]) -> Gtk.Widget:
        key = field["key"]
        label = GLib.markup_escape_text(field.get("label", key))
        desc = GLib.markup_escape_text(field.get("description") or "")
        spec = field["spec"]
        kind = spec["kind"]

        if kind == "toggle":
            cur = bool(self._get_plugin_val(plugin_id, key, spec["default"]))
            row = Adw.SwitchRow(title=label, subtitle=desc)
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
            row = Adw.SpinRow(title=label, subtitle=desc, adjustment=adj, digits=0)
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
            row = Adw.SpinRow(title=label, subtitle=desc, adjustment=adj, digits=2)
            row.connect("notify::value", lambda r, _: self._set_plugin_val(plugin_id, key, float(r.get_value())))
            return row

        if kind == "select":
            options = spec.get("options", [])
            cur = str(self._get_plugin_val(plugin_id, key, spec["default"]))
            row = Adw.ComboRow(title=label, subtitle=desc)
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
            row = Adw.ActionRow(title=label, subtitle=GLib.markup_escape_text(cur or "Not selected"))
            pick_btn = Gtk.Button(label="Browse…")
            pick_btn.set_valign(Gtk.Align.CENTER)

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

                dlg.open(self, None, done)

            pick_btn.connect("clicked", on_pick)
            row.add_suffix(pick_btn)
            return row

        if kind == "keybind":
            cur = str(self._get_plugin_val(plugin_id, key, spec["default"]))
            row = Adw.EntryRow(title=label)
            row.set_text(cur)
            row.connect("changed", lambda r: self._set_plugin_val(plugin_id, key, r.get_text()))

            cap_btn = Gtk.Button(label="Capture Key")
            cap_btn.set_valign(Gtk.Align.CENTER)

            def on_capture(_btn: Gtk.Button) -> None:
                dlg = KeyCaptureDialog(
                    self,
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
        row.connect("changed", lambda r: self._set_plugin_val(plugin_id, key, r.get_text()))
        return row

    def _build_runtime_group(self) -> Adw.PreferencesGroup:
        rt = self._config.setdefault("runtime", {})
        grp = Adw.PreferencesGroup(title="Runtime Settings")

        init_options = [
            ("ime_on", "IME On (Hiragana)"),
            ("direct", "Direct (ASCII Passthrough)"),
        ]
        cur_init = str(rt.get("initial_ime_state", "ime_on")).lower()
        init_row = Adw.ComboRow(
            title="Initial IME State",
            subtitle="Default input mode when starting a new session or application",
        )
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

        log_row = Adw.SwitchRow(
            title="Record Session Log (JSONL)",
            subtitle="Appends key and commit events to ~/.local/share/keybay/logs/session.jsonl",
        )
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
        timeout_row = Adw.SpinRow(
            title="Wasm Execution Timeout (ms)",
            subtitle="Safely isolates Wasm plugins that exceed this execution budget",
            adjustment=timeout_adj,
            digits=0,
        )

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
