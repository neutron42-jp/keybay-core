use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::config::ConfigSchema;
use crate::state::{CandidatePagingInfo, InputMode, Intent, ReadingPreview, SessionState, StateSnapshot};

/// The 5 strictly single-active capability slots of Keybay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlotKind {
    Keymap,
    Preedit,
    Segmenter,
    Converter,
    Layout,
}

impl SlotKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SlotKind::Keymap => "keymap",
            SlotKind::Preedit => "preedit",
            SlotKind::Segmenter => "segmenter",
            SlotKind::Converter => "converter",
            SlotKind::Layout => "layout",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    #[serde(rename = "super")]
    pub super_key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawKeyEvent {
    pub keysym: u32,
    pub keycode: u32,
    pub modifiers: Modifiers,
    #[serde(rename = "isRelease")]
    pub is_release: bool,
    #[serde(rename = "isRepeat")]
    pub is_repeat: bool,
    #[serde(rename = "timestampMs")]
    pub timestamp_ms: u64,
    pub utf8: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum KeymapAction {
    PassThrough,
    Consumed { intents: Vec<Intent> },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreeditBuffer {
    pub raw: String,
    pub text: String,
    pub cursor_char: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value")]
pub enum PreeditOp {
    InsertChar(String),
    Backspace,
    Delete,
    MoveCursor(i32),
    CommitRaw,
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub reading: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub text: String,
    pub reading: String,
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meaning: Option<String>,
    pub source: String,
    pub score: f32,
    #[serde(default)]
    pub id: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertRequest {
    pub segments: Vec<Segment>,
    pub active_segment: usize,
    pub surrounding_text: Option<String>,
    pub surrounding_cursor: u32,
    pub epoch: u64,
    pub is_suggest: bool,
    #[serde(default)]
    pub mode: InputMode,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConvertOutput {
    pub segment_candidates: Vec<Vec<Candidate>>,
    #[serde(default)]
    pub async_pending: bool,
    #[serde(default)]
    pub candidate_paging: Option<CandidatePagingInfo>,
    #[serde(default)]
    pub preedit_spans: Option<Vec<StyledSpan>>,
    #[serde(default)]
    pub preedit_cursor_byte: Option<usize>,
    #[serde(default)]
    pub live_commit_text: Option<String>,
    #[serde(default)]
    pub reading_preview: Option<ReadingPreview>,
    #[serde(default)]
    pub typed_keys: Option<String>,
    #[serde(default)]
    pub prompt_hint: Option<String>,
    #[serde(default)]
    pub candidate_meaning: Option<String>,
    #[serde(default)]
    pub page_size: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommittedSegment {
    pub reading: String,
    pub surface: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutHint {
    #[default]
    NotSet,
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreeditMode {
    #[default]
    ClientInline,
    PopupOnly,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyledSpan {
    pub text: String,
    pub highlight: bool,
    pub underline: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreeditRender {
    pub spans: Vec<StyledSpan>,
    pub cursor_byte: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateListRender {
    pub items: Vec<Candidate>,
    pub cursor_index: Option<usize>,
    pub page_size: u32,
    pub layout_hint: LayoutHint,
    pub selection_labels: Vec<String>,
    #[serde(default)]
    pub total_count: Option<u32>,
    #[serde(default)]
    pub page_offset: u32,
    #[serde(default)]
    pub has_prev: Option<bool>,
    #[serde(default)]
    pub has_next: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletionRange {
    pub offset: i32,
    pub length: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RenderSnapshot {
    pub consumed: bool,
    pub commit_text: Option<String>,
    #[serde(default)]
    pub deletion_range: Option<DeletionRange>,
    pub client_preedit: Option<PreeditRender>,
    pub popup_preedit: Option<PreeditRender>,
    pub aux_up: Option<String>,
    pub aux_down: Option<String>,
    #[serde(default)]
    pub aux_auto_hide_ms: u32,
    pub candidates: Option<CandidateListRender>,
    pub epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMetadata {
    pub id: String,
    pub name: String,
    pub version: String,
    pub provides: Vec<SlotKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_slug: Option<String>,
    pub config_schema: ConfigSchema,
}

pub struct SessionIntentContext<'a> {
    pub preedit_id: &'a str,
    pub segmenter_id: &'a str,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionIntentOutcome {
    pub consumed: bool,
    pub commit_text: Option<String>,
    pub deletion_range: Option<DeletionRange>,
}

pub trait KeymapSlot: Send + Sync {
    fn id(&self) -> &str;
    fn handle_key(&self, key: &RawKeyEvent, state: &StateSnapshot) -> Result<KeymapAction>;
}

pub trait PreeditSlot: Send + Sync {
    fn id(&self) -> &str;
    fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer>;
}

pub trait SegmenterSlot: Send + Sync {
    fn id(&self) -> &str;
    fn segment(
        &self,
        text: &str,
        cursor_byte: usize,
        locked_splits: &[usize],
    ) -> Result<Vec<Segment>>;
}

pub trait ConverterSlot: Send + Sync {
    fn id(&self) -> &str;
    fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput>;
    fn on_commit(&self, _committed: &[CommittedSegment]) -> Result<()> {
        Ok(())
    }

    /// Optional stateful session backend hook (used when an engine like
    /// `mozc_server` owns the full preedit/segment/candidate session state).
    /// Returning `Ok(None)` delegates to the standard stateless slot pipeline.
    fn handle_session_intent(
        &self,
        _session_id: u64,
        _state: &mut SessionState,
        _intent: &Intent,
        _ctx: &SessionIntentContext<'_>,
    ) -> Result<Option<SessionIntentOutcome>> {
        Ok(None)
    }

    fn sync_surrounding(&self, _session_id: u64, _text: &str, _cursor: u32, _anchor: u32) {}
    fn reset_session(&self, _session_id: u64) -> Result<()> {
        Ok(())
    }
    fn close_session(&self, _session_id: u64) {}
}

pub trait LayoutSlot: Send + Sync {
    fn id(&self) -> &str;
    fn render(&self, state: &StateSnapshot) -> Result<RenderSnapshot>;
}
