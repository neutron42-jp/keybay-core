# Keybay コア設計書（Phase 1）

## 1. コンセプトと設計原則

**Keybay** は、`dsh`（Cordis の可逆副作用・Capability Seams・追記ログ射影）と **Hyprland**（「硬くて薄いネイティブコア＋持ち込み式」）の設計思想を統合し、`fcitx5` 上でキー挙動・文節分割・変換・レイアウトのすべてを差し替え可能にする日本語 IME カーネルです。

### 核心ルール
1. **5 スロット・単一アクティブ制（競合ゼロ）**
   IME パイプラインを以下の 5 つの型（スロット）に分割し、各スロットで有効になる実装は常に **1 つだけ** とします。
   - `Keymap`（物理キー入力 → `Intent` 配列または `PassThrough`）
   - `Preedit`（入力文字／編集操作 → 未確定文字列バッファ）
   - `Segmenter`（未確定文字列 → 文節境界リスト）
   - `Converter`（文節リスト → 候補リスト、確定時学習フック）
   - `Layout`（現在の `StateSnapshot` → `InputPanel` 描画指示 `RenderSnapshot`）
   - ※ Phase 2 で `mozc_server` のような一体型エンジンを扱う場合も、例外 API をコアへ増やさず、同一ホストサービスを裏で共有・キャッシュする `Segmenter` / `Converter` アダプタとして両スロットに挿します。
2. **単一スナップショットからの射影（Projection）**
   プラグインは `fcitx5` の UI や文字列確定を直接操作しません。すべての変更は `Intent` としてカーネルに集約され、状態更新後に `Layout` スロットが生成した `RenderSnapshot` を、薄い C++ ブリッジが `fcitx::InputPanel` / `fcitx::CommonCandidateList`（GNOME `kimpanel` や `classicui`）へそのまま反映します。
3. **インプロセス・デュアルランタイム（QuickJS + Wasmtime）**
   - **QuickJS (`keybay-js`)**: `Keymap` や `Layout`、複合オーケストレーションなど頻繁に試行錯誤するプラグインを TypeScript / JavaScript で記述し、`oxc` によるインプロセス型除去と `inotify` で保存即ホットリロードします。
   - **Wasmtime (`keybay-wasm`)**: `Preedit` / `Segmenter` / `Converter` を Component Model（WIT）としてメモリ常駐させ、トラップ・タイムアウト隔離によってプラグイン異常時も `fcitx5` 本体を巻き込まず安全にフォールバックします。
4. **可逆な副作用（`EffectRegistry`）と Epoch 非同期**
   - 設定やプラグインのホットリロード時は、`EffectRegistry` に積まれたクリーンアップを LIFO 順で巻き戻してから新世代をマウントします。
   - 重い非同期推論・外部 IPC は `(session_id, epoch)` 付きで実行し、完了時にユーザーの追加入力で `epoch` が進んでいれば古い結果を自動破棄し、一致した場合のみ `fcitx::EventDispatcher` 経由でメインスレッドへ UI 更新を通知します。

---

## 2. クレート構成

| クレート / ディレクトリ | 役割 |
|---|---|
| `crates/keybay-kernel` | 5 スロット trait、`Intent` / `StateSnapshot` 状態機械、`EffectRegistry`、`ConfigSchema` 検証 |
| `crates/keybay-wasm` | Wasmtime Component Model ホスト、メモリ常駐管理、Epoch タイムアウト・トラップ隔離 |
| `crates/keybay-js` | QuickJS 専用スレッドアクター、`oxc` による `.ts`→`.js` インプロセス変換、割り込みタイムアウト |
| `crates/keybay-host` | エンジン統合、`notify` ホットリロード、フォールバック管理、制御ソケット、`NativeService` 基盤 |
| `crates/keybay-ffi` | C++ ブリッジ向けの安定した C ABI (`keybay_core.h`) |
| `crates/keybay-cli` | ヘッドレスキー入力シミュレーション・スキーマ確認・リロード用 CLI (`keybayctl`) |
| `keybay-settings/` | GTK4 + `libadwaita` による積む設定 UI（5 スロット差し替え＋選択中プラグインの `configSchema` カード自動生成） |
| `fcitx5-keybay/` | 二度と改造しない極薄の固定 C++20 `fcitx5` アドオン (`keybay.so`、`fcitx5-configtool` からの `keybay-settings` 起動対応) |
| `plugins/builtin/` | Phase 1 標準の TS プラグイン（`keymap-default.ts`, `preedit-romaji.ts`, `layout-dynamic.ts`） |

---

## 3. 設定と「積んでく」`configSchema`

`~/.config/keybay/config.toml` で 5 スロットの割り当てと各プラグイン設定を宣言し、各プラグインが返す `configSchema`（トグル・数値スライダー・ドロップダウン・ファイルパス・キーバインド等）をコアが集約して検証・デフォルト補完します。将来的な GTK4 / `libadwaita` 設定画面や `keybayctl schemas` は、このスキーマ一覧を読み取るだけで UI カードを自動生成できます。

---

## 4. Phase 2（Mozc / Hazkey 統合）への接続点

`keybay-host` の `NativeService` レジストリおよび Unix ドメインソケット／サブプロセス基盤は、次のフェーズで以下をプラグインとして追加できるよう設計されています：
- **Mozc モジュール群**: `/usr/libexec/mozc/mozc_server`（`~/.config/mozc/.session.ipc` + `commands.proto`）と通信する `MozcNativeService` を定義し、`Segmenter` / `Converter` スロット用アダプタ（内部キャッシュ付き）として提供。
- **Hazkey 統合**: `hazkey-server`（`$XDG_RUNTIME_DIR/hazkey-server.<uid>.sock` + `hazkey/*.proto`）と通信するサービスを同様にスロットアダプタまたは複合 `Converter` として提供。
