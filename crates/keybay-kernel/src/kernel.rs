use std::sync::Arc;

use anyhow::Result;

use crate::slots::{
    CommittedSegment, ConvertRequest, ConverterSlot, DeletionRange, KeymapAction, KeymapSlot,
    LayoutSlot, PreeditOp, PreeditSlot, RawKeyEvent, RenderSnapshot, Segment, SegmenterSlot,
    SessionIntentContext,
};
use crate::state::{InputMode, Intent, SessionPhase, SessionState};

#[derive(Clone)]
pub struct ActiveSlots {
    pub keymap: Arc<dyn KeymapSlot>,
    pub preedit: Arc<dyn PreeditSlot>,
    pub segmenter: Arc<dyn SegmenterSlot>,
    pub converter: Arc<dyn ConverterSlot>,
    pub layout: Arc<dyn LayoutSlot>,
}

/// Pure Kernel orchestrating the 5 single-active slots over a SessionState.
pub struct Kernel;

impl Kernel {
    pub fn handle_key(
        slots: &ActiveSlots,
        state: &mut SessionState,
        key: &RawKeyEvent,
    ) -> Result<RenderSnapshot> {
        let snap = state.snapshot();
        match slots.keymap.handle_key(key, &snap)? {
            KeymapAction::PassThrough => Ok(RenderSnapshot {
                consumed: false,
                epoch: state.epoch,
                ..Default::default()
            }),
            KeymapAction::Consumed { intents } => {
                Self::apply_intents(slots, state, &intents)
            }
        }
    }

    pub fn apply_intents(
        slots: &ActiveSlots,
        state: &mut SessionState,
        intents: &[Intent],
    ) -> Result<RenderSnapshot> {
        let mut commits: Vec<String> = Vec::new();
        let mut last_deletion: Option<DeletionRange> = None;
        let mut any_consumed = false;
        let prev_mode = state.mode.clone();
        state.mode_popup_ms = None;
        let mode_intent = intents.iter().any(|i| {
            matches!(
                i,
                Intent::ImeOn | Intent::ImeOff | Intent::ImeToggle | Intent::SetMode { .. }
            )
        });
        let ctx = SessionIntentContext {
            preedit_id: slots.preedit.id(),
            segmenter_id: slots.segmenter.id(),
        };

        for intent in intents {
            if let Some(outcome) =
                slots
                    .converter
                    .handle_session_intent(state.session_id, state, intent, &ctx)?
            {
                any_consumed |= outcome.consumed;
                if let Some(c) = outcome.commit_text {
                    commits.push(c);
                }
                if outcome.deletion_range.is_some() {
                    last_deletion = outcome.deletion_range;
                }
            } else {
                any_consumed = true;
                if let Some(c) = Self::apply_single_intent(slots, state, intent)? {
                    commits.push(c);
                }
            }
        }

        let mut snap = state.snapshot();
        snap.mode_changed = state.mode != prev_mode || mode_intent;
        let mut render = slots.layout.render(&snap)?;
        render.consumed = any_consumed;
        render.epoch = state.epoch;
        if last_deletion.is_some() {
            render.deletion_range = last_deletion;
        }
        if !commits.is_empty() {
            let joined = commits.concat();
            match &mut render.commit_text {
                Some(existing) => existing.insert_str(0, &joined),
                None => render.commit_text = Some(joined),
            }
        }
        Ok(render)
    }

    fn apply_single_intent(
        slots: &ActiveSlots,
        state: &mut SessionState,
        intent: &Intent,
    ) -> Result<Option<String>> {
        match intent {
            Intent::NoOp => Ok(None),
            Intent::ImeOn => {
                state.epoch += 1;
                if state.mode == InputMode::Direct {
                    state.mode = InputMode::Hiragana;
                }
                Ok(None)
            }
            Intent::ImeOff => {
                state.epoch += 1;
                let committed = Self::commit_all_internal(slots, state)?;
                state.mode = InputMode::Direct;
                Ok(committed)
            }
            Intent::ImeToggle => {
                state.epoch += 1;
                if state.mode == InputMode::Direct {
                    state.mode = InputMode::Hiragana;
                    Ok(None)
                } else {
                    let committed = Self::commit_all_internal(slots, state)?;
                    state.mode = InputMode::Direct;
                    Ok(committed)
                }
            }
            Intent::RawKey { key } => {
                if key.utf8.is_empty() {
                    Ok(None)
                } else {
                    Self::apply_single_intent(
                        slots,
                        state,
                        &Intent::InputChar {
                            text: key.utf8.clone(),
                        },
                    )
                }
            }
            Intent::InsertSpace { halfwidth } => {
                state.epoch += 1;
                if state.phase == SessionPhase::Idle {
                    Ok(Some(if *halfwidth { " ".into() } else { "　".into() }))
                } else {
                    Self::apply_single_intent(slots, state, &Intent::StartConvert)
                }
            }
            Intent::SetMode { mode } => {
                state.epoch += 1;
                state.mode = mode.clone();
                Ok(None)
            }
            Intent::SetCustomState { data } => {
                if let (Some(dst), Some(src)) = (state.custom_data.as_object_mut(), data.as_object())
                {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
                    }
                } else {
                    state.custom_data = data.clone();
                }
                Ok(None)
            }
            Intent::CommitText { text } => {
                state.epoch += 1;
                Ok(Some(text.clone()))
            }
            Intent::InputChar { text } => {
                state.epoch += 1;
                let mut auto_commit = None;
                if state.phase == SessionPhase::Converting {
                    auto_commit = Self::commit_all_internal(slots, state)?;
                }
                let updated = slots
                    .preedit
                    .apply_edit(&state.preedit, PreeditOp::InsertChar(text.clone()))?;
                state.preedit = updated;
                if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
                    state.clear_composition();
                } else {
                    state.phase = SessionPhase::Composing;
                    state.locked_splits.clear();
                    Self::resegment_and_suggest(slots, state)?;
                }
                Ok(auto_commit)
            }
            Intent::Backspace => {
                state.epoch += 1;
                if state.phase == SessionPhase::Converting {
                    state.phase = SessionPhase::Composing;
                    state.locked_splits.clear();
                }
                let updated = slots
                    .preedit
                    .apply_edit(&state.preedit, PreeditOp::Backspace)?;
                state.preedit = updated;
                if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
                    state.clear_composition();
                } else {
                    state.phase = SessionPhase::Composing;
                    Self::resegment_and_suggest(slots, state)?;
                }
                Ok(None)
            }
            Intent::Delete => {
                state.epoch += 1;
                if state.phase == SessionPhase::Converting {
                    state.phase = SessionPhase::Composing;
                    state.locked_splits.clear();
                }
                let updated = slots
                    .preedit
                    .apply_edit(&state.preedit, PreeditOp::Delete)?;
                state.preedit = updated;
                if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
                    state.clear_composition();
                } else {
                    state.phase = SessionPhase::Composing;
                    Self::resegment_and_suggest(slots, state)?;
                }
                Ok(None)
            }
            Intent::MoveCursor { delta } => {
                state.epoch += 1;
                let updated = slots
                    .preedit
                    .apply_edit(&state.preedit, PreeditOp::MoveCursor(*delta))?;
                state.preedit = updated;
                Self::resegment_and_suggest(slots, state)?;
                Ok(None)
            }
            Intent::CursorHome => {
                state.epoch += 1;
                let updated = slots
                    .preedit
                    .apply_edit(&state.preedit, PreeditOp::MoveCursor(-(state.preedit.cursor_char as i32)))?;
                state.preedit = updated;
                Self::resegment_and_suggest(slots, state)?;
                Ok(None)
            }
            Intent::CursorEnd => {
                state.epoch += 1;
                let updated = slots
                    .preedit
                    .apply_edit(&state.preedit, PreeditOp::MoveCursor(i32::MAX / 2))?;
                state.preedit = updated;
                Self::resegment_and_suggest(slots, state)?;
                Ok(None)
            }
            Intent::StartConvert | Intent::PredictAndConvert => {
                state.epoch += 1;
                if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
                    return Ok(None);
                }
                if !state.preedit.raw.is_empty() {
                    state.preedit = slots
                        .preedit
                        .apply_edit(&state.preedit, PreeditOp::CommitRaw)?;
                }
                state.phase = SessionPhase::Converting;
                Self::resegment_and_convert(slots, state, false)?;
                Ok(None)
            }
            Intent::NextCandidate => {
                if state.phase != SessionPhase::Converting {
                    return Self::apply_single_intent(slots, state, &Intent::StartConvert);
                }
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && !cands.is_empty()
                {
                    let sel = &mut state.selected_candidate[state.active_segment];
                    *sel = (*sel + 1) % cands.len();
                }
                Ok(None)
            }
            Intent::PrevCandidate => {
                if state.phase != SessionPhase::Converting {
                    return Ok(None);
                }
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && !cands.is_empty()
                {
                    let sel = &mut state.selected_candidate[state.active_segment];
                    *sel = if *sel == 0 { cands.len() - 1 } else { *sel - 1 };
                }
                Ok(None)
            }
            Intent::SelectCandidate { index: _ } | Intent::SelectCandidateById { id: _ } => {
                if let Intent::SelectCandidate { index } = intent {
                    state.epoch += 1;
                    if let Some(cands) = state.segment_candidates.get(state.active_segment)
                        && *index < cands.len()
                    {
                        state.selected_candidate[state.active_segment] = *index;
                    }
                }
                Ok(None)
            }
            Intent::SelectPageCandidate { page_index } => {
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && !cands.is_empty()
                {
                    let cur = state.selected_candidate[state.active_segment];
                    let ps = state.page_size.max(1);
                    let page_start = (cur / ps) * ps;
                    let target = page_start + *page_index;
                    if target < cands.len() {
                        state.selected_candidate[state.active_segment] = target;
                    }
                }
                Ok(None)
            }
            Intent::NextPage => {
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && !cands.is_empty()
                {
                    let ps = state.page_size.max(1);
                    let cur = state.selected_candidate[state.active_segment];
                    let next = ((cur / ps) + 1) * ps;
                    state.selected_candidate[state.active_segment] =
                        if next < cands.len() { next } else { 0 };
                }
                Ok(None)
            }
            Intent::PrevPage => {
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && !cands.is_empty()
                {
                    let ps = state.page_size.max(1);
                    let cur = state.selected_candidate[state.active_segment];
                    let page_start = (cur / ps) * ps;
                    if page_start >= ps {
                        state.selected_candidate[state.active_segment] = page_start - ps;
                    } else {
                        let last_page = ((cands.len() - 1) / ps) * ps;
                        state.selected_candidate[state.active_segment] = last_page;
                    }
                }
                Ok(None)
            }
            Intent::MoveSegment { delta } => {
                state.epoch += 1;
                if state.segments.is_empty() {
                    return Ok(None);
                }
                let len = state.segments.len() as isize;
                let next = (state.active_segment as isize + *delta as isize).rem_euclid(len);
                state.active_segment = next as usize;
                Ok(None)
            }
            Intent::FocusFirstSegment => {
                state.epoch += 1;
                state.active_segment = 0;
                Ok(None)
            }
            Intent::FocusLastSegment => {
                state.epoch += 1;
                state.active_segment = state.segments.len().saturating_sub(1);
                Ok(None)
            }
            Intent::ResizeSegment { delta } => {
                state.epoch += 1;
                if state.segments.is_empty() || *delta == 0 {
                    return Ok(None);
                }
                Self::resize_active_segment(slots, state, *delta)?;
                Ok(None)
            }
            Intent::CommitAll => {
                state.epoch += 1;
                Self::commit_all_internal(slots, state)
            }
            Intent::CommitFirstSegment => {
                state.epoch += 1;
                Self::commit_first_segment_internal(slots, state)
            }
            Intent::CommitRaw => {
                state.epoch += 1;
                let text = format!("{}{}", state.preedit.text, state.preedit.raw);
                state.clear_composition();
                Ok(if text.is_empty() { None } else { Some(text) })
            }
            Intent::Cancel => {
                state.epoch += 1;
                match state.phase {
                    SessionPhase::Idle => Ok(None),
                    SessionPhase::Converting => {
                        state.phase = SessionPhase::Composing;
                        state.locked_splits.clear();
                        Self::resegment_and_suggest(slots, state)?;
                        Ok(None)
                    }
                    SessionPhase::Composing => {
                        state.clear_composition();
                        Ok(None)
                    }
                }
            }
            Intent::ClearAll => {
                state.epoch += 1;
                state.clear_composition();
                Ok(None)
            }
            Intent::Undo | Intent::Reconvert | Intent::Transliterate { .. } => Ok(None),
            Intent::MergeAsyncCandidates {
                epoch,
                segment_idx,
                candidates,
                replace,
            } => {
                if *epoch != state.epoch {
                    return Ok(None);
                }
                if let Some(existing) = state.segment_candidates.get_mut(*segment_idx) {
                    if *replace {
                        *existing = candidates.clone();
                        if let Some(sel) = state.selected_candidate.get_mut(*segment_idx) {
                            *sel = 0;
                        }
                    } else {
                        for c in candidates {
                            if !existing.iter().any(|e| e.text == c.text) {
                                existing.push(c.clone());
                            }
                        }
                    }
                }
                Ok(None)
            }
        }
    }

    fn cursor_byte_in(text: &str, cursor_char: usize) -> usize {
        text.char_indices()
            .nth(cursor_char)
            .map(|(b, _)| b)
            .unwrap_or(text.len())
    }

    fn resegment_and_suggest(slots: &ActiveSlots, state: &mut SessionState) -> Result<()> {
        Self::resegment_and_convert(slots, state, true)
    }

    fn resegment_and_convert(
        slots: &ActiveSlots,
        state: &mut SessionState,
        is_suggest: bool,
    ) -> Result<()> {
        if state.preedit.text.is_empty() {
            state.segments.clear();
            state.segment_candidates.clear();
            state.selected_candidate.clear();
            state.active_segment = 0;
            return Ok(());
        }
        let cursor_byte = Self::cursor_byte_in(&state.preedit.text, state.preedit.cursor_char);
        let mut segments =
            slots
                .segmenter
                .segment(&state.preedit.text, cursor_byte, &state.locked_splits)?;
        if segments.is_empty() {
            segments.push(Segment {
                reading: state.preedit.text.clone(),
                start_byte: 0,
                end_byte: state.preedit.text.len(),
                locked: false,
            });
        }
        if state.active_segment >= segments.len() {
            state.active_segment = segments.len().saturating_sub(1);
        }

        let req = ConvertRequest {
            segments: segments.clone(),
            active_segment: state.active_segment,
            surrounding_text: state.surrounding_text.clone(),
            surrounding_cursor: state.surrounding_cursor,
            epoch: state.epoch,
            is_suggest,
        };
        let out = slots.converter.convert(&req)?;
        let seg_count = segments.len();
        state.segments = segments;
        state.segment_candidates = out.segment_candidates;
        state.segment_candidates.resize_with(seg_count, Vec::new);
        state.selected_candidate = vec![0; seg_count];
        Ok(())
    }

    fn resize_active_segment(
        slots: &ActiveSlots,
        state: &mut SessionState,
        delta_chars: i32,
    ) -> Result<()> {
        let active = state.active_segment;
        let seg = &state.segments[active];
        let full = &state.preedit.text;
        let start_byte = seg.start_byte;
        let cur_end_byte = seg.end_byte;

        // Compute new end byte on UTF-8 char boundaries, minimum 1 char in segment.
        let tail = &full[start_byte..];
        let seg_char_len = full[start_byte..cur_end_byte].chars().count() as isize;
        let max_chars = tail.chars().count() as isize;
        let new_chars = (seg_char_len + delta_chars as isize).clamp(1, max_chars) as usize;
        let new_end_byte = start_byte
            + tail
                .char_indices()
                .nth(new_chars)
                .map(|(b, _)| b)
                .unwrap_or(tail.len());

        // Lock boundaries up through active segment, drop splits past new_end_byte.
        let mut locked: Vec<usize> = state
            .segments
            .iter()
            .take(active)
            .map(|s| s.end_byte)
            .collect();
        if new_end_byte < full.len() {
            locked.push(new_end_byte);
        }
        locked.sort_unstable();
        locked.dedup();
        state.locked_splits = locked;

        state.phase = SessionPhase::Converting;
        Self::resegment_and_convert(slots, state, false)
    }

    fn commit_all_internal(
        slots: &ActiveSlots,
        state: &mut SessionState,
    ) -> Result<Option<String>> {
        if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
            state.clear_composition();
            return Ok(None);
        }
        if !state.preedit.raw.is_empty() {
            state.preedit = slots
                .preedit
                .apply_edit(&state.preedit, PreeditOp::CommitRaw)?;
            Self::resegment_and_convert(slots, state, false)?;
        }

        let mut committed_text = String::new();
        let mut committed_segments = Vec::new();
        if state.phase == SessionPhase::Converting && !state.segments.is_empty() {
            for (i, seg) in state.segments.iter().enumerate() {
                let surface = state
                    .segment_candidates
                    .get(i)
                    .and_then(|cands| {
                        let idx = *state.selected_candidate.get(i).unwrap_or(&0);
                        cands.get(idx).map(|c| c.text.clone())
                    })
                    .unwrap_or_else(|| seg.reading.clone());
                committed_text.push_str(&surface);
                committed_segments.push(CommittedSegment {
                    reading: seg.reading.clone(),
                    surface,
                });
            }
        } else {
            committed_text = state.preedit.text.clone();
            if !committed_text.is_empty() {
                committed_segments.push(CommittedSegment {
                    reading: committed_text.clone(),
                    surface: committed_text.clone(),
                });
            }
        }

        if !committed_segments.is_empty() {
            slots.converter.on_commit(&committed_segments)?;
        }
        state.clear_composition();
        if committed_text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(committed_text))
        }
    }

    fn commit_first_segment_internal(
        slots: &ActiveSlots,
        state: &mut SessionState,
    ) -> Result<Option<String>> {
        if state.segments.len() <= 1 {
            return Self::commit_all_internal(slots, state);
        }

        let seg = state.segments[0].clone();
        let surface = state
            .segment_candidates
            .first()
            .and_then(|cands| {
                let idx = *state.selected_candidate.first().unwrap_or(&0);
                cands.get(idx).map(|c| c.text.clone())
            })
            .unwrap_or_else(|| seg.reading.clone());

        slots.converter.on_commit(&[CommittedSegment {
            reading: seg.reading.clone(),
            surface: surface.clone(),
        }])?;

        let consumed_bytes = seg.end_byte;
        let remaining_text = state.preedit.text[consumed_bytes..].to_string();
        let remaining_chars = remaining_text.chars().count();
        state.preedit = crate::slots::PreeditBuffer {
            raw: String::new(),
            text: remaining_text,
            cursor_char: remaining_chars,
        };
        state.locked_splits = state
            .locked_splits
            .iter()
            .filter_map(|&b| b.checked_sub(consumed_bytes).filter(|&x| x > 0))
            .collect();
        state.active_segment = 0;
        Self::resegment_and_convert(slots, state, false)?;
        Ok(Some(surface))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slots::*;
    use crate::state::StateSnapshot;

    struct MockKeymap;
    impl KeymapSlot for MockKeymap {
        fn id(&self) -> &str {
            "mock.keymap"
        }
        fn handle_key(&self, key: &RawKeyEvent, state: &StateSnapshot) -> Result<KeymapAction> {
            if key.is_release {
                return Ok(KeymapAction::PassThrough);
            }
            if key.utf8 == " " {
                if state.phase == SessionPhase::Composing {
                    return Ok(KeymapAction::Consumed {
                        intents: vec![Intent::StartConvert],
                    });
                } else if state.phase == SessionPhase::Converting {
                    return Ok(KeymapAction::Consumed {
                        intents: vec![Intent::NextCandidate],
                    });
                }
            }
            if key.keysym == 0xff0d && state.phase != SessionPhase::Idle {
                return Ok(KeymapAction::Consumed {
                    intents: vec![Intent::CommitAll],
                });
            }
            if !key.utf8.is_empty() {
                return Ok(KeymapAction::Consumed {
                    intents: vec![Intent::InputChar {
                        text: key.utf8.clone(),
                    }],
                });
            }
            Ok(KeymapAction::PassThrough)
        }
    }

    struct MockPreedit;
    impl PreeditSlot for MockPreedit {
        fn id(&self) -> &str {
            "mock.preedit"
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

    struct MockSegmenter;
    impl SegmenterSlot for MockSegmenter {
        fn id(&self) -> &str {
            "mock.segmenter"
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
                .filter(|&b| b > 0 && b < text.len())
                .collect();
            if splits.is_empty() && text == "にほんごを" {
                splits.push("にほんご".len());
            }
            splits.sort_unstable();
            splits.dedup();

            let mut out = Vec::new();
            let mut start = 0;
            for b in splits {
                out.push(Segment {
                    reading: text[start..b].to_string(),
                    start_byte: start,
                    end_byte: b,
                    locked: locked_splits.contains(&b),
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

    struct MockConverter;
    impl ConverterSlot for MockConverter {
        fn id(&self) -> &str {
            "mock.converter"
        }
        fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput> {
            let mut seg_cands = Vec::new();
            for s in &req.segments {
                let mut cands = Vec::new();
                if s.reading == "にほんご" {
                    cands.push(Candidate {
                        text: "日本語".into(),
                        reading: s.reading.clone(),
                        comment: Some("名詞".into()),
                        source: "mock".into(),
                        score: 1.0,
                        id: None,
                    });
                }
                cands.push(Candidate {
                    text: s.reading.clone(),
                    reading: s.reading.clone(),
                    comment: None,
                    source: "echo".into(),
                    score: 0.1,
                    id: None,
                });
                seg_cands.push(cands);
            }
            Ok(ConvertOutput {
                segment_candidates: seg_cands,
                async_pending: false,
            })
        }
    }

    struct MockLayout;
    impl LayoutSlot for MockLayout {
        fn id(&self) -> &str {
            "mock.layout"
        }
        fn render(&self, state: &StateSnapshot) -> Result<RenderSnapshot> {
            if state.phase == SessionPhase::Idle {
                return Ok(RenderSnapshot::default());
            }
            let spans = state
                .segments
                .iter()
                .enumerate()
                .map(|(i, s)| StyledSpan {
                    text: if state.phase == SessionPhase::Converting {
                        state
                            .segment_candidates
                            .get(i)
                            .and_then(|c| c.get(state.selected_candidate[i]))
                            .map(|c| c.text.clone())
                            .unwrap_or_else(|| s.reading.clone())
                    } else {
                        s.reading.clone()
                    },
                    highlight: state.phase == SessionPhase::Converting && i == state.active_segment,
                    underline: true,
                })
                .collect();
            let candidates = if state.phase == SessionPhase::Converting {
                state
                    .segment_candidates
                    .get(state.active_segment)
                    .map(|items| CandidateListRender {
                        items: items.clone(),
                        cursor_index: Some(state.selected_candidate[state.active_segment]),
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
                    cursor_byte: 0,
                }),
                candidates,
                epoch: state.epoch,
                ..Default::default()
            })
        }
    }

    fn make_slots() -> ActiveSlots {
        ActiveSlots {
            keymap: Arc::new(MockKeymap),
            preedit: Arc::new(MockPreedit),
            segmenter: Arc::new(MockSegmenter),
            converter: Arc::new(MockConverter),
            layout: Arc::new(MockLayout),
        }
    }

    #[test]
    fn full_pipeline_segment_resize_and_epoch_async() {
        let slots = make_slots();
        let mut session = SessionState::new(1);

        let r1 = Kernel::apply_intents(
            &slots,
            &mut session,
            &[Intent::InputChar {
                text: "にほんごを".into(),
            }],
        )
        .unwrap();
        assert_eq!(session.phase, SessionPhase::Composing);
        assert_eq!(session.segments.len(), 2);
        assert_eq!(r1.client_preedit.unwrap().spans[0].text, "にほんご");

        let r2 = Kernel::apply_intents(&slots, &mut session, &[Intent::StartConvert]).unwrap();
        assert_eq!(session.phase, SessionPhase::Converting);
        assert_eq!(r2.candidates.as_ref().unwrap().items[0].text, "日本語");

        // Stale async epoch should be ignored.
        let stale_epoch = session.epoch - 1;
        Kernel::apply_intents(
            &slots,
            &mut session,
            &[Intent::MergeAsyncCandidates {
                epoch: stale_epoch,
                segment_idx: 0,
                candidates: vec![Candidate {
                    text: "Stale".into(),
                    reading: "にほんご".into(),
                    comment: None,
                    source: "async".into(),
                    score: 9.0,
                    id: None,
                }],
                replace: false,
            }],
        )
        .unwrap();
        assert!(
            !session.segment_candidates[0]
                .iter()
                .any(|c| c.text == "Stale")
        );

        // Matching epoch should merge.
        let cur_epoch = session.epoch;
        Kernel::apply_intents(
            &slots,
            &mut session,
            &[Intent::MergeAsyncCandidates {
                epoch: cur_epoch,
                segment_idx: 0,
                candidates: vec![Candidate {
                    text: "二本語".into(),
                    reading: "にほんご".into(),
                    comment: Some("async".into()),
                    source: "async".into(),
                    score: 0.5,
                    id: None,
                }],
                replace: false,
            }],
        )
        .unwrap();
        assert!(
            session.segment_candidates[0]
                .iter()
                .any(|c| c.text == "二本語")
        );

        // Resize active segment by -1 char ("にほんご" -> "にほん").
        Kernel::apply_intents(&slots, &mut session, &[Intent::ResizeSegment { delta: -1 }])
            .unwrap();
        assert_eq!(session.segments[0].reading, "にほん");
        assert_eq!(session.segments[1].reading, "ごを");

        // Commit all.
        let r_commit = Kernel::apply_intents(&slots, &mut session, &[Intent::CommitAll]).unwrap();
        assert_eq!(r_commit.commit_text.as_deref(), Some("にほんごを"));
        assert_eq!(session.phase, SessionPhase::Idle);
    }
}
