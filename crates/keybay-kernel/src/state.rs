use serde::{Deserialize, Serialize};

use crate::slots::{Candidate, PreeditBuffer, RawKeyEvent, Segment, StyledSpan};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputMode {
    #[default]
    Hiragana,
    Katakana,
    HalfKatakana,
    FullAlpha,
    HalfAlpha,
    Direct,
    Custom(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslitTarget {
    Hiragana,
    Katakana,
    HalfKatakana,
    FullAlpha,
    HalfAlpha,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionPhase {
    #[default]
    Idle,
    Composing,
    Converting,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Intent {
    ImeOn,
    ImeOff,
    ImeToggle,
    InputChar {
        text: String,
    },
    RawKey {
        key: RawKeyEvent,
    },
    InsertSpace {
        #[serde(default)]
        halfwidth: bool,
    },
    Backspace,
    Delete,
    MoveCursor {
        delta: i32,
    },
    CursorHome,
    CursorEnd,
    StartConvert,
    PredictAndConvert,
    NextCandidate,
    PrevCandidate,
    SelectCandidate {
        index: usize,
    },
    SelectPageCandidate {
        page_index: usize,
    },
    SelectCandidateById {
        id: i32,
    },
    NextPage,
    PrevPage,
    MoveSegment {
        delta: i32,
    },
    FocusFirstSegment,
    FocusLastSegment,
    ResizeSegment {
        delta: i32,
    },
    CommitAll,
    CommitFirstSegment,
    CommitRaw,
    CommitText {
        text: String,
    },
    Cancel,
    ClearAll,
    Undo,
    Reconvert,
    Transliterate {
        target: TranslitTarget,
    },
    SetMode {
        mode: InputMode,
    },
    SetCustomState {
        data: serde_json::Value,
    },
    MergeAsyncCandidates {
        epoch: u64,
        segment_idx: usize,
        candidates: Vec<Candidate>,
        replace: bool,
    },
    NoOp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadingPreview {
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub focus: String,
    #[serde(default)]
    pub after: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidatePagingInfo {
    pub total_count: Option<u32>,
    pub page_offset: u32,
    pub has_prev: Option<bool>,
    pub has_next: Option<bool>,
    pub footer_label: Option<String>,
    #[serde(default)]
    pub unfocused: bool,
    #[serde(default)]
    pub selection_labels: Vec<String>,
    #[serde(default)]
    pub numbered: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    pub session_id: u64,
    pub epoch: u64,
    pub phase: SessionPhase,
    pub mode: InputMode,
    pub preedit: PreeditBuffer,
    pub preedit_spans: Option<Vec<StyledSpan>>,
    pub preedit_cursor_byte: Option<usize>,
    pub segments: Vec<Segment>,
    pub locked_splits: Vec<usize>,
    pub active_segment: usize,
    pub segment_candidates: Vec<Vec<Candidate>>,
    pub selected_candidate: Vec<usize>,
    pub page_size: usize,
    #[serde(default)]
    pub candidate_paging: Option<CandidatePagingInfo>,
    #[serde(default)]
    pub reading_preview: Option<ReadingPreview>,
    #[serde(default)]
    pub typed_keys: Option<String>,
    #[serde(default)]
    pub prompt_hint: Option<String>,
    #[serde(default)]
    pub candidate_meaning: Option<String>,
    #[serde(default)]
    pub mode_popup_ms: Option<u32>,
    #[serde(default)]
    pub live_commit_text: Option<String>,
    pub surrounding_text: Option<String>,
    pub surrounding_cursor: u32,
    pub surrounding_anchor: u32,
    pub custom_data: serde_json::Value,
    #[serde(skip)]
    pub suggest_cache_key: Option<(String, usize, InputMode, Option<String>, u32)>,
    #[serde(skip)]
    pub base_preedit_spans: Option<Vec<StyledSpan>>,
    #[serde(skip)]
    pub base_preedit_cursor_byte: Option<usize>,
    #[serde(skip)]
    pub slot_preedit: PreeditBuffer,
}

impl SessionState {
    pub fn new(session_id: u64) -> Self {
        Self::with_initial_mode(session_id, InputMode::Hiragana)
    }

    pub fn with_initial_mode(session_id: u64, mode: InputMode) -> Self {
        Self {
            session_id,
            epoch: 0,
            phase: SessionPhase::Idle,
            mode,
            preedit: PreeditBuffer::default(),
            preedit_spans: None,
            preedit_cursor_byte: None,
            segments: Vec::new(),
            locked_splits: Vec::new(),
            active_segment: 0,
            segment_candidates: Vec::new(),
            selected_candidate: Vec::new(),
            page_size: 9,
            candidate_paging: None,
            reading_preview: None,
            typed_keys: None,
            prompt_hint: None,
            candidate_meaning: None,
            mode_popup_ms: None,
            live_commit_text: None,
            surrounding_text: None,
            surrounding_cursor: 0,
            surrounding_anchor: 0,
            custom_data: serde_json::Value::Object(serde_json::Map::new()),
            suggest_cache_key: None,
            base_preedit_spans: None,
            base_preedit_cursor_byte: None,
            slot_preedit: PreeditBuffer::default(),
        }
    }

    pub fn clear_composition(&mut self) {
        self.phase = SessionPhase::Idle;
        self.preedit = PreeditBuffer::default();
        self.slot_preedit = PreeditBuffer::default();
        self.preedit_spans = None;
        self.preedit_cursor_byte = None;
        self.segments.clear();
        self.locked_splits.clear();
        self.active_segment = 0;
        self.segment_candidates.clear();
        self.selected_candidate.clear();
        self.candidate_paging = None;
        self.reading_preview = None;
        self.typed_keys = None;
        self.prompt_hint = None;
        self.candidate_meaning = None;
        self.live_commit_text = None;
        self.invalidate_suggest_cache();
    }

    pub fn invalidate_suggest_cache(&mut self) {
        self.suggest_cache_key = None;
        self.base_preedit_spans = None;
        self.base_preedit_cursor_byte = None;
    }

    pub fn snapshot(&self) -> StateSnapshot {
        StateSnapshot {
            session_id: self.session_id,
            epoch: self.epoch,
            phase: self.phase,
            mode: self.mode.clone(),
            preedit: self.preedit.clone(),
            preedit_spans: self.preedit_spans.clone(),
            preedit_cursor_byte: self.preedit_cursor_byte,
            segments: self.segments.clone(),
            active_segment: self.active_segment,
            segment_candidates: self.segment_candidates.clone(),
            selected_candidate: self.selected_candidate.clone(),
            page_size: self.page_size,
            candidate_paging: self.candidate_paging.clone(),
            reading_preview: self.reading_preview.clone(),
            typed_keys: self.typed_keys.clone(),
            prompt_hint: self.prompt_hint.clone(),
            candidate_meaning: self.candidate_meaning.clone(),
            mode_popup_ms: self.mode_popup_ms,
            surrounding_text: self.surrounding_text.clone(),
            surrounding_cursor: self.surrounding_cursor,
            custom_data: self.custom_data.clone(),
            mode_changed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub session_id: u64,
    pub epoch: u64,
    pub phase: SessionPhase,
    pub mode: InputMode,
    pub preedit: PreeditBuffer,
    #[serde(default)]
    pub preedit_spans: Option<Vec<StyledSpan>>,
    #[serde(default)]
    pub preedit_cursor_byte: Option<usize>,
    pub segments: Vec<Segment>,
    pub active_segment: usize,
    pub segment_candidates: Vec<Vec<Candidate>>,
    pub selected_candidate: Vec<usize>,
    pub page_size: usize,
    #[serde(default)]
    pub candidate_paging: Option<CandidatePagingInfo>,
    #[serde(default)]
    pub reading_preview: Option<ReadingPreview>,
    #[serde(default)]
    pub typed_keys: Option<String>,
    #[serde(default)]
    pub prompt_hint: Option<String>,
    #[serde(default)]
    pub candidate_meaning: Option<String>,
    #[serde(default)]
    pub mode_popup_ms: Option<u32>,
    pub surrounding_text: Option<String>,
    pub surrounding_cursor: u32,
    pub custom_data: serde_json::Value,
    #[serde(default)]
    pub mode_changed: bool,
}
