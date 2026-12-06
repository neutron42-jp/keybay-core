use super::*;
use keybay_kernel::Modifiers;

fn key_char(ch: &str, ts: u64) -> RawKeyEvent {
    let sym = ch.chars().next().unwrap_or('\0') as u32;
    RawKeyEvent {
        keysym: sym,
        keycode: 0,
        modifiers: Modifiers::default(),
        is_release: false,
        is_repeat: false,
        timestamp_ms: ts,
        utf8: ch.to_string(),
    }
}

fn key_sym(sym: u32, shift: bool, ts: u64) -> RawKeyEvent {
    RawKeyEvent {
        keysym: sym,
        keycode: 0,
        modifiers: Modifiers {
            shift,
            ..Default::default()
        },
        is_release: false,
        is_repeat: false,
        timestamp_ms: ts,
        utf8: String::new(),
    }
}

#[test]
fn end_to_end_builtin_plugins_typing_convert_and_hot_reload() {
    let temp = std::env::temp_dir().join(format!("keybay-test-{}", std::process::id()));
    let mod_dir = temp.join("modules");
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).unwrap();

    let engine = KeybayEngine::new_with_modules_dir(temp.clone(), mod_dir, None).unwrap();
    engine.create_session(1);

    for (i, ch) in ["n", "i", "h", "o", "n", "g", "o"].iter().enumerate() {
        let r = engine.handle_key(1, &key_char(ch, 10 + i as u64)).unwrap();
        assert!(r.consumed);
    }
    let r_space = engine.handle_key(1, &key_char(" ", 30)).unwrap();
    let cands = r_space.candidates.expect("should produce candidate list");
    assert_eq!(cands.items[0].text, "日本語");

    let r_enter = engine.handle_key(1, &key_sym(0xff0d, false, 40)).unwrap();
    assert_eq!(r_enter.commit_text.as_deref(), Some("日本語"));

    std::fs::write(
        temp.join("config.toml"),
        r#"
[plugins."builtin.layout-dynamic"]
layout_mode = "vertical"
page_size = 5
"#,
    )
    .unwrap();
    engine.reload_from_disk().unwrap();

    for (i, ch) in ["k", "a", "n", "j", "i"].iter().enumerate() {
        engine.handle_key(1, &key_char(ch, 100 + i as u64)).unwrap();
    }
    let r_vert = engine.handle_key(1, &key_char(" ", 120)).unwrap();
    let c2 = r_vert.candidates.unwrap();
    assert_eq!(c2.layout_hint, keybay_kernel::LayoutHint::Vertical);
    assert_eq!(c2.page_size, 5);

    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn epoch_async_wakeup_and_native_service_and_control_ipc() {
    use std::sync::atomic::AtomicUsize;

    let temp = std::env::temp_dir().join(format!("keybay-async-test-{}", std::process::id()));
    let mod_dir = temp.join("modules");
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).unwrap();

    let wakeups = Arc::new(AtomicUsize::new(0));
    let wakeups_cb = wakeups.clone();
    let engine = KeybayEngine::new_with_modules_dir(
        temp.clone(),
        mod_dir,
        Some(Arc::new(move |_sid| {
            wakeups_cb.fetch_add(1, Ordering::Relaxed);
        })),
    )
    .unwrap();

    let ping = engine
        .native_registry()
        .call_json("host.info", "ping", "{}")
        .unwrap();
    assert!(ping.contains("\"ok\":true"));

    engine.create_session(7);
    for (i, ch) in ["n", "i", "h", "o", "n", "g", "o"].iter().enumerate() {
        engine.handle_key(7, &key_char(ch, 10 + i as u64)).unwrap();
    }
    let conv = engine.handle_key(7, &key_char(" ", 30)).unwrap();
    let epoch = conv.epoch;

    let applied_stale = engine
        .push_async_candidates(
            7,
            epoch - 1,
            0,
            vec![Candidate {
                text: "Stale".into(),
                reading: "にほんご".into(),
                comment: None,
                meaning: None,
                source: "async".into(),
                score: 1.0,
                id: None,
            }],
            false,
        )
        .unwrap();
    assert!(!applied_stale);
    assert_eq!(wakeups.load(Ordering::Relaxed), 0);

    let applied_ok = engine
        .push_async_candidates(
            7,
            epoch,
            0,
            vec![Candidate {
                text: "日本語Async".into(),
                reading: "にほんご".into(),
                comment: Some("SlowPath".into()),
                meaning: None,
                source: "async".into(),
                score: 2.0,
                id: None,
            }],
            false,
        )
        .unwrap();
    assert!(applied_ok);
    assert_eq!(wakeups.load(Ordering::Relaxed), 1);
    let polled = engine.poll_snapshot(7).expect("pending snapshot queued");
    assert!(
        polled
            .candidates
            .unwrap()
            .items
            .iter()
            .any(|c| c.text == "日本語Async")
    );

    let sock_path = temp.join("control.sock");
    crate::ipc::start_control_server(&engine, sock_path.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let resp =
        crate::ipc::send_control_request(&sock_path, &crate::ipc::ControlRequest::Status).unwrap();
    assert!(matches!(resp, crate::ipc::ControlResponse::Ok { .. }));

    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn git_repo_import_local_path_and_url() {
    use std::process::Command;

    let temp = std::env::temp_dir().join(format!("keybay-git-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    let src_repo = temp.join("src-sample-converter");
    let cfg_dir = temp.join("cfg");
    let mod_dir = temp.join("modules");
    std::fs::create_dir_all(src_repo.join("plugins")).unwrap();
    std::fs::create_dir_all(&cfg_dir).unwrap();

    std::fs::write(
        src_repo.join("keybay-module.toml"),
        r#"
id = "sample"
name = "Sample Git Converter"
version = "0.1.0"
plugins = ["plugins/conv.ts"]
"#,
    )
    .unwrap();
    std::fs::write(
        src_repo.join("plugins/conv.ts"),
        r#"
export const manifest = {
  id: 'sample.converter',
  name: 'Sample Git Converter',
  version: '0.1.0',
  provides: ['converter'],
  configSchema: { plugin_id: 'sample.converter', display_name: 'Sample Git Converter', fields: [] },
};
export function apply() {
  return {
    convert(req: { segments: { reading: string }[] }) {
      return {
        segment_candidates: req.segments.map((s) => [{
          text: 'GIT:' + s.reading,
          reading: s.reading,
          source: 'sample',
          score: 1.0,
        }]),
        async_pending: false,
      };
    },
  };
}
"#,
    )
    .unwrap();

    assert!(Command::new("git").args(["init"]).current_dir(&src_repo).status().unwrap().success());
    assert!(
        Command::new("git")
            .args(["add", "."])
            .current_dir(&src_repo)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args([
                "-c", "user.name=Test",
                "-c", "user.email=test@example.com",
                "commit", "-m", "init",
            ])
            .current_dir(&src_repo)
            .status()
            .unwrap()
            .success()
    );

    let engine = KeybayEngine::new_with_modules_dir(cfg_dir.clone(), mod_dir.clone(), None).unwrap();
    let rec = engine
        .import_module(&src_repo.to_string_lossy(), None)
        .unwrap();
    assert_eq!(rec.slug, "src-sample-converter");
    assert!(
        engine
            .catalog()
            .plugins
            .iter()
            .any(|p| p.id == "sample.converter")
    );

    std::fs::write(
        cfg_dir.join("config.toml"),
        r#"
[slots]
converter = "sample.converter"
"#,
    )
    .unwrap();
    engine.reload_from_disk().unwrap();
    engine.create_session(5);
    engine.handle_key(5, &key_char("a", 10)).unwrap();
    let conv = engine.handle_key(5, &key_char(" ", 20)).unwrap();
    assert_eq!(conv.candidates.unwrap().items[0].text, "GIT:あ");

    engine.remove_module("src-sample-converter").unwrap();
    assert!(engine.list_imported_modules().is_empty());

    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn dynamic_external_mozc_and_hazkey_modules_when_present() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let parent = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .unwrap();
    // Check either ../modules/mozc (after layout split) or ../../modules/mozc (before layout split)
    let modules_base = if parent.join("modules/mozc").is_dir() {
        parent.join("modules")
    } else if manifest_dir.parent().unwrap().parent().unwrap().join("modules/mozc").is_dir() {
        manifest_dir.parent().unwrap().parent().unwrap().join("modules")
    } else {
        eprintln!("skipping external mozc/hazkey integration test: modules/ not beside workspace");
        return;
    };

    let mozc_src = modules_base.join("mozc");
    let hazkey_src = modules_base.join("hazkey");

    let temp = std::env::temp_dir().join(format!("keybay-ext-mods-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    let cfg_dir = temp.join("cfg");
    let mod_dir = temp.join("modules");
    std::fs::create_dir_all(&cfg_dir).unwrap();

    let engine = KeybayEngine::new_with_modules_dir(cfg_dir.clone(), mod_dir, None).unwrap();
    let m_mozc = engine.import_module(&mozc_src.to_string_lossy(), None).unwrap();
    assert!(m_mozc.native_library_path.is_some());

    let ipc_file = std::env::var("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
        .join(".config/mozc/.session.ipc");
    if ipc_file.exists() {
        std::fs::write(
            cfg_dir.join("config.toml"),
            r#"
[slots]
keymap = "mozc.keymap"
preedit = "mozc.preedit"
segmenter = "mozc.segmenter"
converter = "mozc.converter"
layout = "mozc.layout"
"#,
        )
        .unwrap();
        engine.reload_from_disk().unwrap();
        engine.create_session(99);
        for (i, ch) in ["n", "i", "h", "o", "n", "g", "o"].iter().enumerate() {
            engine.handle_key(99, &key_char(ch, 10 + i as u64)).unwrap();
        }
        let conv = engine.handle_key(99, &key_char(" ", 30)).unwrap();
        let pre: String = conv.client_preedit.unwrap().spans.into_iter().map(|s| s.text).collect();
        assert!(!pre.is_empty());
        let menu = engine.handle_key(99, &key_char(" ", 35)).unwrap();
        let cands = menu.candidates.expect("mozc candidate window should open");
        assert!(cands.items.iter().any(|c| c.text == "日本語"));
        let enter = engine.handle_key(99, &key_sym(0xff0d, false, 40)).unwrap();
        assert!(enter.commit_text.is_some());
        engine.remove_session(99);
    }

    if hazkey_src.is_dir() {
        let m_haz = engine.import_module(&hazkey_src.to_string_lossy(), None).unwrap();
        assert!(m_haz.native_library_path.is_some());
    }

    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn initial_ime_state_direct_and_ime_on() {
    let temp = std::env::temp_dir().join(format!("keybay-init-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).unwrap();

    let engine = KeybayEngine::new(temp.clone(), None).unwrap();
    engine.create_session(1);
    let snap_on = engine.handle_key(1, &key_char("a", 10)).unwrap();
    assert!(snap_on.consumed);
    assert_eq!(
        snap_on
            .client_preedit
            .unwrap()
            .spans
            .into_iter()
            .map(|s| s.text)
            .collect::<String>(),
        "あ"
    );
    engine.reset_session(1).unwrap();

    std::fs::write(
        temp.join("config.toml"),
        "[runtime]\ninitial_ime_state = \"direct\"\n",
    )
    .unwrap();
    engine.reload_from_disk().unwrap();
    assert_eq!(engine.initial_input_mode(), keybay_kernel::InputMode::Direct);

    // Existing idle session switches to Direct, and a brand-new session starts Direct too.
    let snap_idle_direct = engine.handle_key(1, &key_char("a", 20)).unwrap();
    assert!(!snap_idle_direct.consumed);

    engine.create_session(2);
    let snap_new_direct = engine.handle_key(2, &key_char("a", 30)).unwrap();
    assert!(!snap_new_direct.consumed);

    // Turning IME On enables Japanese input cleanly.
    engine.apply_intents(2, &[keybay_kernel::Intent::ImeOn]).unwrap();
    let snap_after_on = engine.handle_key(2, &key_char("a", 40)).unwrap();
    assert!(snap_after_on.consumed);
    assert_eq!(
        snap_after_on
            .client_preedit
            .unwrap()
            .spans
            .into_iter()
            .map(|s| s.text)
            .collect::<String>(),
        "あ"
    );

    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn middleware_plugins_stack_and_transform_end_to_end() {
    let temp = std::env::temp_dir().join(format!("keybay-mw-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(temp.join("plugins")).unwrap();

    // Drop a custom JS middleware plugin overriding preedit (".." -> "…") and layout aux tag.
    std::fs::write(
        temp.join("plugins/mw_dots.ts"),
        r#"
export const manifest = {
  id: 'custom.mw-dots',
  name: 'Ellipsis Dot Rewrite',
  version: '0.1.0',
  provides: [],
  hooks: ['preedit', 'layout'],
  defaultPriority: 400,
  configSchema: { plugin_id: 'custom.mw-dots', display_name: 'Dots', fields: [] },
};
export function apply() {
  return {
    onPreedit(buf) {
      if (buf.text.endsWith('。。')) {
        return { ...buf, text: buf.text.slice(0, -2) + '…', cursor_char: buf.cursor_char - 1 };
      }
      return buf;
    },
    onLayout(render) {
      return { ...render, aux_up: (render.aux_up || '') + '[MW]' };
    },
  };
}
"#,
    )
    .unwrap();

    std::fs::write(
        temp.join("config.toml"),
        r#"
[middlewares]
preedit = ["custom.mw-dots"]
converter = ["builtin.mw-emoji-candidates", "builtin.mw-cand-dedup"]
layout = ["custom.mw-dots"]
"#,
    )
    .unwrap();

    let engine = KeybayEngine::new(temp.clone(), None).unwrap();
    let cat = engine.catalog();
    assert!(cat.plugins.iter().any(|p| p.id == "builtin.mw-emoji-candidates"));
    assert!(cat.plugins.iter().any(|p| p.id == "builtin.mw-cand-dedup"));
    assert!(cat.plugins.iter().any(|p| p.id == "builtin.mw-capitalize-en"));
    assert!(cat.plugins.iter().any(|p| p.id == "custom.mw-dots"));
    assert_eq!(
        cat.active_middlewares.converter,
        vec!["builtin.mw-emoji-candidates", "builtin.mw-cand-dedup"]
    );

    engine.create_session(1);
    // "neko" + "Space" triggers emoji middleware appending 🐱 / 🐈!
    for ch in ["n", "e", "k", "o"] {
        engine.handle_key(1, &key_char(ch, 10)).unwrap();
    }
    let space = engine.handle_key(1, &key_sym(0x0020, false, 20)).unwrap();
    let cand_texts: Vec<String> = space
        .candidates
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(cand_texts.iter().any(|t| t == "🐱"), "got {cand_texts:?}");
    assert!(space.aux_up.as_deref().is_some_and(|s| s.ends_with("[MW]")));

    let _ = std::fs::remove_dir_all(&temp);
}
