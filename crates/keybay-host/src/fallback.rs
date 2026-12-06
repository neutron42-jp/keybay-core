use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use keybay_kernel::{
    Candidate, CandidateListRender, CommittedSegment, ConvertOutput, ConvertRequest, ConverterSlot,
    Intent, KeymapAction, KeymapSlot, LayoutHint, LayoutSlot, MiddlewarePlugin, PreeditBuffer,
    PreeditOp, PreeditRender, PreeditSlot, RawKeyEvent, RenderSnapshot, Segment, SegmenterSlot,
    SessionIntentContext, SessionIntentOutcome, SessionPhase, SessionState, StateSnapshot,
    StyledSpan,
};
use tracing::warn;

/// Pure-Rust emergency fallback implementations so `fcitx5` never stops accepting
/// input even if a JS or Wasm plugin traps, times out, or fails validation.
pub struct FallbackKeymap;
impl KeymapSlot for FallbackKeymap {
    fn id(&self) -> &str {
        "fallback.keymap"
    }
    fn handle_key(&self, key: &RawKeyEvent, state: &StateSnapshot) -> Result<KeymapAction> {
        if key.is_release {
            return Ok(KeymapAction::PassThrough);
        }
        if state.phase != SessionPhase::Idle && key.keysym == 0xff0d {
            return Ok(KeymapAction::Consumed {
                intents: vec![keybay_kernel::Intent::CommitAll],
            });
        }
        if state.phase != SessionPhase::Idle && key.keysym == 0xff1b {
            return Ok(KeymapAction::Consumed {
                intents: vec![keybay_kernel::Intent::Cancel],
            });
        }
        if state.phase != SessionPhase::Idle && key.keysym == 0xff08 {
            return Ok(KeymapAction::Consumed {
                intents: vec![keybay_kernel::Intent::Backspace],
            });
        }
        Ok(KeymapAction::PassThrough)
    }
}

pub struct FallbackPreedit;
impl PreeditSlot for FallbackPreedit {
    fn id(&self) -> &str {
        "fallback.preedit"
    }
    fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer> {
        let mut next = state.clone();
        match op {
            PreeditOp::InsertChar(s) => {
                next.text.push_str(&s);
                next.cursor_char = next.text.chars().count();
            }
            PreeditOp::Backspace => {
                next.text.pop();
                next.cursor_char = next.text.chars().count();
            }
            PreeditOp::CommitRaw => next.raw.clear(),
            PreeditOp::Clear => return Ok(PreeditBuffer::default()),
            _ => {}
        }
        Ok(next)
    }
}

pub struct FallbackSegmenter;
impl SegmenterSlot for FallbackSegmenter {
    fn id(&self) -> &str {
        "fallback.segmenter"
    }
    fn segment(
        &self,
        text: &str,
        _cursor_byte: usize,
        locked_splits: &[usize],
    ) -> Result<Vec<Segment>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut splits: Vec<usize> = locked_splits
            .iter()
            .copied()
            .filter(|&b| b > 0 && b < text.len() && text.is_char_boundary(b))
            .collect();
        splits.sort_unstable();
        splits.dedup();
        let mut out = Vec::new();
        let mut start = 0;
        for b in splits {
            out.push(Segment {
                reading: text[start..b].to_string(),
                start_byte: start,
                end_byte: b,
                locked: true,
            });
            start = b;
        }
        out.push(Segment {
            reading: text[start..].to_string(),
            start_byte: start,
            end_byte: text.len(),
            locked: false,
        });
        Ok(out)
    }
}

pub struct FallbackConverter;
impl ConverterSlot for FallbackConverter {
    fn id(&self) -> &str {
        "fallback.converter"
    }
    fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput> {
        let segment_candidates = req
            .segments
            .iter()
            .map(|s| {
                vec![Candidate {
                    text: s.reading.clone(),
                    reading: s.reading.clone(),
                    comment: None,
                    meaning: None,
                    source: "fallback".to_string(),
                    score: 0.1,
                    id: None,
                }]
            })
            .collect();
        Ok(ConvertOutput {
            segment_candidates,
            async_pending: false,
            ..Default::default()
        })
    }
}

pub struct FallbackLayout;
impl LayoutSlot for FallbackLayout {
    fn id(&self) -> &str {
        "fallback.layout"
    }
    fn render(&self, state: &StateSnapshot) -> Result<RenderSnapshot> {
        if state.phase == SessionPhase::Idle {
            return Ok(RenderSnapshot {
                consumed: true,
                epoch: state.epoch,
                ..Default::default()
            });
        }
        let spans = vec![StyledSpan {
            text: format!("{}{}", state.preedit.text, state.preedit.raw),
            highlight: false,
            underline: true,
        }];
        let candidates = if state.phase == SessionPhase::Converting {
            state
                .segment_candidates
                .get(state.active_segment)
                .map(|items| CandidateListRender {
                    items: items.clone(),
                    cursor_index: Some(state.selected_candidate.get(state.active_segment).copied().unwrap_or(0)),
                    page_size: state.page_size as u32,
                    layout_hint: LayoutHint::Horizontal,
                    selection_labels: (1..=9).map(|n| n.to_string()).collect(),
                    total_count: None,
                    page_offset: 0,
                    has_prev: None,
                    has_next: None,
                })
        } else {
            None
        };
        Ok(RenderSnapshot {
            consumed: true,
            client_preedit: Some(PreeditRender {
                spans,
                cursor_byte: state.preedit.text.len() + state.preedit.raw.len(),
            }),
            candidates,
            epoch: state.epoch,
            ..Default::default()
        })
    }
}

/// Fail-safe wrapper around any slot implementation: if the primary plugin
/// traps, times out, or throws, it marks itself faulted and routes seamlessly
/// to the fallback slot.
pub struct SafeKeymapSlot {
    pub primary: Arc<dyn KeymapSlot>,
    pub faulted: AtomicBool,
}
impl KeymapSlot for SafeKeymapSlot {
    fn id(&self) -> &str {
        if self.faulted.load(Ordering::Relaxed) {
            "fallback.keymap"
        } else {
            self.primary.id()
        }
    }
    fn handle_key(&self, key: &RawKeyEvent, state: &StateSnapshot) -> Result<KeymapAction> {
        if !self.faulted.load(Ordering::Relaxed) {
            match self.primary.handle_key(key, state) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    self.faulted.store(true, Ordering::Relaxed);
                    warn!(plugin = %self.primary.id(), error = %e, "keymap faulted; switching to fallback");
                }
            }
        }
        FallbackKeymap.handle_key(key, state)
    }
}

pub struct SafePreeditSlot {
    pub primary: Arc<dyn PreeditSlot>,
    pub faulted: AtomicBool,
}
impl PreeditSlot for SafePreeditSlot {
    fn id(&self) -> &str {
        if self.faulted.load(Ordering::Relaxed) {
            "fallback.preedit"
        } else {
            self.primary.id()
        }
    }
    fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer> {
        if !self.faulted.load(Ordering::Relaxed) {
            match self.primary.apply_edit(state, op.clone()) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    self.faulted.store(true, Ordering::Relaxed);
                    warn!(plugin = %self.primary.id(), error = %e, "preedit faulted; switching to fallback");
                }
            }
        }
        FallbackPreedit.apply_edit(state, op)
    }
}

pub struct SafeSegmenterSlot {
    pub primary: Arc<dyn SegmenterSlot>,
    pub faulted: AtomicBool,
}
impl SegmenterSlot for SafeSegmenterSlot {
    fn id(&self) -> &str {
        if self.faulted.load(Ordering::Relaxed) {
            "fallback.segmenter"
        } else {
            self.primary.id()
        }
    }
    fn segment(
        &self,
        text: &str,
        cursor_byte: usize,
        locked_splits: &[usize],
    ) -> Result<Vec<Segment>> {
        if !self.faulted.load(Ordering::Relaxed) {
            match self.primary.segment(text, cursor_byte, locked_splits) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    self.faulted.store(true, Ordering::Relaxed);
                    warn!(plugin = %self.primary.id(), error = %e, "segmenter faulted; switching to fallback");
                }
            }
        }
        FallbackSegmenter.segment(text, cursor_byte, locked_splits)
    }
}

pub struct SafeConverterSlot {
    pub primary: Arc<dyn ConverterSlot>,
    pub faulted: AtomicBool,
}
impl ConverterSlot for SafeConverterSlot {
    fn id(&self) -> &str {
        if self.faulted.load(Ordering::Relaxed) {
            "fallback.converter"
        } else {
            self.primary.id()
        }
    }
    fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput> {
        if !self.faulted.load(Ordering::Relaxed) {
            match self.primary.convert(req) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    self.faulted.store(true, Ordering::Relaxed);
                    warn!(plugin = %self.primary.id(), error = %e, "converter faulted; switching to fallback");
                }
            }
        }
        FallbackConverter.convert(req)
    }
    fn on_commit(&self, committed: &[CommittedSegment]) -> Result<()> {
        if !self.faulted.load(Ordering::Relaxed) {
            if let Err(e) = self.primary.on_commit(committed) {
                warn!(plugin = %self.primary.id(), error = %e, "converter on_commit error");
            }
        }
        Ok(())
    }
    fn handle_session_intent(
        &self,
        session_id: u64,
        state: &mut SessionState,
        intent: &Intent,
        ctx: &SessionIntentContext<'_>,
    ) -> Result<Option<SessionIntentOutcome>> {
        if !self.faulted.load(Ordering::Relaxed) {
            match self
                .primary
                .handle_session_intent(session_id, state, intent, ctx)
            {
                Ok(v) => return Ok(v),
                Err(e) => {
                    self.faulted.store(true, Ordering::Relaxed);
                    warn!(plugin = %self.primary.id(), error = %e, "converter session intent faulted; switching to fallback");
                }
            }
        }
        FallbackConverter.handle_session_intent(session_id, state, intent, ctx)
    }
    fn sync_surrounding(&self, session_id: u64, text: &str, cursor: u32, anchor: u32) {
        if !self.faulted.load(Ordering::Relaxed) {
            self.primary.sync_surrounding(session_id, text, cursor, anchor);
        }
    }
    fn reset_session(&self, session_id: u64) -> Result<()> {
        if !self.faulted.load(Ordering::Relaxed) {
            let _ = self.primary.reset_session(session_id);
        }
        Ok(())
    }
    fn close_session(&self, session_id: u64) {
        self.primary.close_session(session_id);
    }
}

pub struct SafeLayoutSlot {
    pub primary: Arc<dyn LayoutSlot>,
    pub faulted: AtomicBool,
}
impl LayoutSlot for SafeLayoutSlot {
    fn id(&self) -> &str {
        if self.faulted.load(Ordering::Relaxed) {
            "fallback.layout"
        } else {
            self.primary.id()
        }
    }
    fn render(&self, state: &StateSnapshot) -> Result<RenderSnapshot> {
        if !self.faulted.load(Ordering::Relaxed) {
            match self.primary.render(state) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    self.faulted.store(true, Ordering::Relaxed);
                    warn!(plugin = %self.primary.id(), error = %e, "layout faulted; switching to fallback");
                }
            }
        }
        FallbackLayout.render(state)
    }
}

pub struct SafeMiddlewarePlugin {
    pub primary: Arc<dyn MiddlewarePlugin>,
    pub faulted: AtomicBool,
}

impl SafeMiddlewarePlugin {
    fn run_guard<T>(
        &self,
        hook_name: &str,
        fallback: T,
        f: impl FnOnce(&Arc<dyn MiddlewarePlugin>) -> Result<T>,
    ) -> T {
        if self.faulted.load(Ordering::Relaxed) {
            return fallback;
        }
        match f(&self.primary) {
            Ok(v) => v,
            Err(e) => {
                self.faulted.store(true, Ordering::Relaxed);
                warn!(
                    plugin = %self.primary.id(),
                    hook = hook_name,
                    error = %e,
                    "middleware faulted; bypassing"
                );
                fallback
            }
        }
    }
}

impl MiddlewarePlugin for SafeMiddlewarePlugin {
    fn id(&self) -> &str {
        self.primary.id()
    }

    fn on_raw_key(&self, key: RawKeyEvent, state: &StateSnapshot) -> Result<RawKeyEvent> {
        let fb = key.clone();
        Ok(self.run_guard("raw_key", fb, |p| p.on_raw_key(key, state)))
    }

    fn on_keymap(&self, action: KeymapAction, state: &StateSnapshot) -> Result<KeymapAction> {
        let fb = action.clone();
        Ok(self.run_guard("keymap", fb, |p| p.on_keymap(action, state)))
    }

    fn on_preedit(&self, buf: PreeditBuffer, state: &StateSnapshot) -> Result<PreeditBuffer> {
        let fb = buf.clone();
        Ok(self.run_guard("preedit", fb, |p| p.on_preedit(buf, state)))
    }

    fn on_segmenter(&self, segments: Vec<Segment>, state: &StateSnapshot) -> Result<Vec<Segment>> {
        let fb = segments.clone();
        Ok(self.run_guard("segmenter", fb, |p| p.on_segmenter(segments, state)))
    }

    fn on_convert_request(
        &self,
        req: ConvertRequest,
        state: &StateSnapshot,
    ) -> Result<ConvertRequest> {
        let fb = req.clone();
        Ok(self.run_guard("convert_request", fb, |p| p.on_convert_request(req, state)))
    }

    fn on_converter(
        &self,
        out: ConvertOutput,
        req: &ConvertRequest,
        state: &StateSnapshot,
    ) -> Result<ConvertOutput> {
        let fb = out.clone();
        Ok(self.run_guard("converter", fb, |p| p.on_converter(out, req, state)))
    }

    fn on_layout(&self, render: RenderSnapshot, state: &StateSnapshot) -> Result<RenderSnapshot> {
        let fb = render.clone();
        Ok(self.run_guard("layout", fb, |p| p.on_layout(render, state)))
    }
}
