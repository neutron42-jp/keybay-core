use std::sync::Arc;

use anyhow::Result;

use crate::slots::{
    Candidate, CommittedSegment, ConvertRequest, ConverterSlot, DeletionRange, KeymapAction,
    KeymapSlot, LayoutSlot, MiddlewarePipeline, PreeditBuffer, PreeditOp, PreeditSlot, RawKeyEvent,
    RenderSnapshot, Segment, SegmenterSlot, SessionIntentContext, StyledSpan,
};
use crate::state::{InputMode, Intent, SessionPhase, SessionState};
use crate::translit::{to_hiragana, transliterate_text};

#[derive(Clone)]
pub struct ActiveSlots {
    pub keymap: Arc<dyn KeymapSlot>,
    pub preedit: Arc<dyn PreeditSlot>,
    pub segmenter: Arc<dyn SegmenterSlot>,
    pub converter: Arc<dyn ConverterSlot>,
    pub layout: Arc<dyn LayoutSlot>,
    pub middlewares: MiddlewarePipeline,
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
        let effective_key = slots.middlewares.run_raw_key(key.clone(), &snap)?;
        let action = slots.keymap.handle_key(&effective_key, &snap)?;
        let effective_action = slots.middlewares.run_keymap(action, &snap)?;
        match effective_action {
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
        render = slots.middlewares.run_layout(render, &snap)?;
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
                Self::clear_translit_cache(state);
                let at_end = state.preedit.cursor_char >= state.preedit.text.chars().count();
                let was_empty = state.preedit.text.is_empty() && state.preedit.raw.is_empty();
                if at_end && text.is_ascii() && (was_empty || state.typed_keys.is_some()) {
                    match &mut state.typed_keys {
                        Some(k) => k.push_str(text),
                        None => state.typed_keys = Some(text.clone()),
                    }
                } else {
                    state.typed_keys = None;
                }
                Self::apply_preedit_edit(
                    slots,
                    state,
                    PreeditOp::InsertChar(text.clone()),
                )?;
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
                Self::clear_translit_cache(state);
                if state.phase == SessionPhase::Converting {
                    state.phase = SessionPhase::Composing;
                    state.locked_splits.clear();
                    state.invalidate_suggest_cache();
                }
                let had_raw = !state.preedit.raw.is_empty();
                let at_end = state.preedit.cursor_char >= state.preedit.text.chars().count();
                if had_raw && at_end {
                    if let Some(k) = &mut state.typed_keys {
                        k.pop();
                    }
                } else {
                    state.typed_keys = None;
                }
                Self::apply_preedit_edit(slots, state, PreeditOp::Backspace)?;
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
                Self::clear_translit_cache(state);
                state.typed_keys = None;
                if state.phase == SessionPhase::Converting {
                    state.phase = SessionPhase::Composing;
                    state.locked_splits.clear();
                    state.invalidate_suggest_cache();
                }
                Self::apply_preedit_edit(slots, state, PreeditOp::Delete)?;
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
                Self::apply_preedit_edit(slots, state, PreeditOp::MoveCursor(*delta))?;
                Self::resegment_and_suggest(slots, state)?;
                Ok(None)
            }
            Intent::CursorHome => {
                state.epoch += 1;
                let back = -(state.slot_preedit.cursor_char as i32);
                Self::apply_preedit_edit(slots, state, PreeditOp::MoveCursor(back))?;
                Self::resegment_and_suggest(slots, state)?;
                Ok(None)
            }
            Intent::CursorEnd => {
                state.epoch += 1;
                Self::apply_preedit_edit(slots, state, PreeditOp::MoveCursor(i32::MAX / 2))?;
                Self::resegment_and_suggest(slots, state)?;
                Ok(None)
            }
            Intent::StartConvert => {
                state.epoch += 1;
                if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
                    return Ok(None);
                }
                if !state.slot_preedit.raw.is_empty() || !state.preedit.raw.is_empty() {
                    Self::apply_preedit_edit(slots, state, PreeditOp::CommitRaw)?;
                }
                state.phase = SessionPhase::Converting;
                Self::resegment_and_convert(slots, state, false)?;
                Ok(None)
            }
            Intent::PredictAndConvert => {
                state.epoch += 1;
                if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
                    return Ok(None);
                }
                if state.phase == SessionPhase::Composing
                    && state.preedit.raw.is_empty()
                    && state
                        .candidate_paging
                        .as_ref()
                        .is_some_and(|p| p.unfocused)
                    && let Some(cands) = state
                        .segment_candidates
                        .get(state.active_segment)
                        .filter(|c| !c.is_empty())
                        .cloned()
                {
                    let full = state.preedit.text.clone();
                    state.phase = SessionPhase::Converting;
                    state.invalidate_suggest_cache();
                    state.segments = vec![Segment {
                        reading: full.clone(),
                        start_byte: 0,
                        end_byte: full.len(),
                        locked: false,
                    }];
                    state.active_segment = 0;
                    state.segment_candidates = vec![cands];
                    state.selected_candidate = vec![0];
                    state.prompt_hint = None;
                    Self::refresh_converting_preview(state);
                    return Ok(None);
                }
                if !state.slot_preedit.raw.is_empty() || !state.preedit.raw.is_empty() {
                    Self::apply_preedit_edit(slots, state, PreeditOp::CommitRaw)?;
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
                Self::refresh_converting_preview(state);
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
                Self::refresh_converting_preview(state);
                Ok(None)
            }
            Intent::SelectCandidate { index } => {
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && *index < cands.len()
                {
                    state.phase = SessionPhase::Converting;
                    state.selected_candidate[state.active_segment] = *index;
                    Self::refresh_converting_preview(state);
                }
                Ok(None)
            }
            Intent::SelectCandidateById { id } => {
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && !cands.is_empty()
                {
                    let target = cands
                        .iter()
                        .position(|c| c.id == Some(*id))
                        .or_else(|| usize::try_from(*id).ok().filter(|&i| i < cands.len()));
                    if let Some(idx) = target {
                        state.phase = SessionPhase::Converting;
                        state.selected_candidate[state.active_segment] = idx;
                        Self::refresh_converting_preview(state);
                    }
                }
                Ok(None)
            }
            Intent::SelectPageCandidate { page_index } => {
                state.epoch += 1;
                if let Some(cands) = state.segment_candidates.get(state.active_segment)
                    && !cands.is_empty()
                {
                    let cur = *state.selected_candidate.get(state.active_segment).unwrap_or(&0);
                    let ps = state.page_size.max(1);
                    let page_start = if state.phase == SessionPhase::Converting {
                        (cur / ps) * ps
                    } else {
                        0
                    };
                    let target = page_start + *page_index;
                    if target < cands.len() {
                        state.phase = SessionPhase::Converting;
                        state.selected_candidate[state.active_segment] = target;
                        Self::refresh_converting_preview(state);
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
                    Self::refresh_converting_preview(state);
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
                    Self::refresh_converting_preview(state);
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
                Self::refresh_converting_preview(state);
                Ok(None)
            }
            Intent::FocusFirstSegment => {
                state.epoch += 1;
                state.active_segment = 0;
                Self::refresh_converting_preview(state);
                Ok(None)
            }
            Intent::FocusLastSegment => {
                state.epoch += 1;
                state.active_segment = state.segments.len().saturating_sub(1);
                Self::refresh_converting_preview(state);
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
                        state.invalidate_suggest_cache();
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
            Intent::Transliterate { target } => {
                state.epoch += 1;
                if state.preedit.text.is_empty() && state.preedit.raw.is_empty() {
                    return Ok(None);
                }
                if !state.slot_preedit.raw.is_empty() || !state.preedit.raw.is_empty() {
                    Self::apply_preedit_edit(slots, state, PreeditOp::CommitRaw)?;
                }
                if state.phase == SessionPhase::Converting
                    && !state.segments.is_empty()
                    && state.active_segment < state.segments.len()
                {
                    let seg = state.segments[state.active_segment].clone();
                    let source_hira = to_hiragana(&seg.reading);
                    let source_ascii = if state.segments.len() == 1 {
                        state.typed_keys.as_deref()
                    } else {
                        None
                    };
                    let converted = transliterate_text(&source_hira, source_ascii, *target);
                    let cands = &mut state.segment_candidates[state.active_segment];
                    if let Some(pos) = cands.iter().position(|c| c.text == converted) {
                        state.selected_candidate[state.active_segment] = pos;
                    } else {
                        cands.insert(
                            0,
                            Candidate {
                                text: converted,
                                reading: seg.reading,
                                comment: None,
                                meaning: None,
                                source: "translit".into(),
                                score: 1.0,
                                id: None,
                            },
                        );
                        state.selected_candidate[state.active_segment] = 0;
                    }
                    Self::refresh_converting_preview(state);
                } else {
                    let orig_hira = Self::ensure_translit_source_hira(state);
                    let orig_ascii = Self::ensure_translit_source_ascii(state);
                    let converted =
                        transliterate_text(&orig_hira, orig_ascii.as_deref(), *target);
                    let char_len = converted.chars().count();
                    let byte_len = converted.len();
                    state.phase = SessionPhase::Composing;
                    state.invalidate_suggest_cache();
                    state.preedit = PreeditBuffer {
                        raw: String::new(),
                        text: converted.clone(),
                        cursor_char: char_len,
                    };
                    state.slot_preedit = state.preedit.clone();
                    state.preedit_spans = None;
                    state.preedit_cursor_byte = None;
                    state.live_commit_text = None;
                    state.segments = vec![Segment {
                        reading: converted,
                        start_byte: 0,
                        end_byte: byte_len,
                        locked: false,
                    }];
                    state.active_segment = 0;
                    state.segment_candidates.clear();
                    state.selected_candidate.clear();
                    state.candidate_paging = None;
                    state.reading_preview = None;
                    state.prompt_hint = None;
                    state.candidate_meaning = None;
                }
                Ok(None)
            }
            Intent::Undo | Intent::Reconvert => Ok(None),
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

    fn apply_preedit_edit(
        slots: &ActiveSlots,
        state: &mut SessionState,
        op: PreeditOp,
    ) -> Result<()> {
        let updated_slot = slots.preedit.apply_edit(&state.slot_preedit, op)?;
        state.slot_preedit = updated_slot.clone();
        state.preedit = if slots.middlewares.preedit.is_empty() {
            updated_slot
        } else {
            let snap = state.snapshot();
            slots.middlewares.run_preedit(updated_slot, &snap)?
        };
        Ok(())
    }

    fn apply_composing_spans(
        state: &mut SessionState,
        base_spans: Option<&[StyledSpan]>,
        base_cursor_byte: Option<usize>,
    ) {
        let cursor_at_end = state.preedit.cursor_char >= state.preedit.text.chars().count();
        if let Some(base) = base_spans
            && cursor_at_end
        {
            let mut spans = base.to_vec();
            let mut cursor_byte =
                base_cursor_byte.unwrap_or_else(|| spans.iter().map(|s| s.text.len()).sum());
            if !state.preedit.raw.is_empty() && state.phase == SessionPhase::Composing {
                cursor_byte += state.preedit.raw.len();
                spans.push(StyledSpan {
                    text: state.preedit.raw.clone(),
                    highlight: false,
                    underline: true,
                });
            }
            state.preedit_spans = Some(spans);
            state.preedit_cursor_byte = Some(cursor_byte);
        } else {
            state.preedit_spans = None;
            state.preedit_cursor_byte = None;
        }
    }

    fn resegment_and_convert(
        slots: &ActiveSlots,
        state: &mut SessionState,
        is_suggest: bool,
    ) -> Result<()> {
        if state.preedit.text.is_empty() {
            state.invalidate_suggest_cache();
            state.segments.clear();
            state.segment_candidates.clear();
            state.selected_candidate.clear();
            state.active_segment = 0;
            return Ok(());
        }
        let cache_key = is_suggest.then(|| {
            (
                state.preedit.text.clone(),
                state.preedit.cursor_char,
                state.mode.clone(),
                state.surrounding_text.clone(),
                state.surrounding_cursor,
            )
        });
        if is_suggest
            && state.phase == SessionPhase::Composing
            && state.locked_splits.is_empty()
            && state.suggest_cache_key.as_ref() == cache_key.as_ref()
        {
            let base_spans = state.base_preedit_spans.clone();
            let base_cursor = state.base_preedit_cursor_byte;
            Self::apply_composing_spans(state, base_spans.as_deref(), base_cursor);
            return Ok(());
        }

        let mut segments = if is_suggest && state.locked_splits.is_empty() {
            vec![Segment {
                reading: state.preedit.text.clone(),
                start_byte: 0,
                end_byte: state.preedit.text.len(),
                locked: false,
            }]
        } else {
            let cursor_byte = Self::cursor_byte_in(&state.preedit.text, state.preedit.cursor_char);
            let segs = if state.locked_splits.contains(&state.preedit.text.len()) {
                Self::segments_from_locked_splits(&state.preedit.text, &state.locked_splits)
            } else {
                slots
                    .segmenter
                    .segment(&state.preedit.text, cursor_byte, &state.locked_splits)?
            };
            if slots.middlewares.segmenter.is_empty() {
                segs
            } else {
                let snap = state.snapshot();
                slots.middlewares.run_segmenter(segs, &snap)?
            }
        };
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

        let mut req = ConvertRequest {
            segments: segments.clone(),
            active_segment: state.active_segment,
            surrounding_text: state.surrounding_text.clone(),
            surrounding_cursor: state.surrounding_cursor,
            epoch: state.epoch,
            is_suggest,
            mode: state.mode.clone(),
        };
        let needs_snap = !slots.middlewares.convert_request.is_empty()
            || !slots.middlewares.converter.is_empty();
        let state_snap = needs_snap.then(|| state.snapshot());
        if let Some(ref snap) = state_snap
            && !slots.middlewares.convert_request.is_empty()
        {
            req = slots.middlewares.run_convert_request(req, snap)?;
        }
        let mut out = slots.converter.convert(&req)?;
        if let Some(ref snap) = state_snap
            && !slots.middlewares.converter.is_empty()
        {
            out = slots.middlewares.run_converter(out, &req, snap)?;
        }
        let seg_count = segments.len();
        state.segments = segments;
        state.segment_candidates = out.segment_candidates;
        state.segment_candidates.resize_with(seg_count, Vec::new);
        state.selected_candidate = vec![0; seg_count];

        state.candidate_paging = out.candidate_paging;
        state.reading_preview = out.reading_preview;
        if out.typed_keys.is_some() {
            state.typed_keys = out.typed_keys;
        }
        state.prompt_hint = out.prompt_hint;
        state.live_commit_text = out.live_commit_text;
        if let Some(ps) = out.page_size {
            state.page_size = ps.clamp(1, 9);
        }
        state.candidate_meaning = out.candidate_meaning.or_else(|| {
            (state.phase == SessionPhase::Converting)
                .then(|| Self::focused_candidate_meaning(state))
                .flatten()
        });

        let base_spans = out.preedit_spans;
        let base_cursor = out.preedit_cursor_byte;
        if is_suggest && state.locked_splits.is_empty() {
            state.suggest_cache_key = cache_key;
            state.base_preedit_spans = base_spans.clone();
            state.base_preedit_cursor_byte = base_cursor;
        } else {
            state.invalidate_suggest_cache();
        }
        Self::apply_composing_spans(state, base_spans.as_deref(), base_cursor);
        Ok(())
    }

    fn focused_candidate_meaning(state: &SessionState) -> Option<String> {
        let cands = state.segment_candidates.get(state.active_segment)?;
        let &sel = state.selected_candidate.get(state.active_segment)?;
        let chosen = cands.get(sel)?;
        if chosen.meaning.is_some() {
            return chosen.meaning.clone();
        }
        // Preserve converter meaning notes passed in `comment` while avoiding
        // repeating short bracketed inline tags such as `[環境依存]` in AuxDown.
        chosen.comment.as_ref().and_then(|c| {
            let trimmed = c.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                None
            } else {
                Some(c.clone())
            }
        })
    }

    fn refresh_converting_preview(state: &mut SessionState) {
        if state.phase == SessionPhase::Converting
            && let Some(p) = &mut state.candidate_paging
        {
            p.unfocused = false;
            if p.total_count.is_some()
                && let Some(cands) = state.segment_candidates.get(state.active_segment)
            {
                p.total_count = Some(cands.len() as u32);
            }
        }
        if state.segments.len() == 1
            && let Some(seg) = state.segments.first()
            && let Some(cands) = state.segment_candidates.first()
            && let Some(&sel) = state.selected_candidate.first()
            && let Some(chosen) = cands.get(sel)
            && !chosen.reading.is_empty()
            && chosen.reading.len() < seg.reading.len()
            && seg.reading.starts_with(&chosen.reading)
            && seg.reading.is_char_boundary(chosen.reading.len())
        {
            let tail = &seg.reading[chosen.reading.len()..];
            let cursor_byte = chosen.text.len() + tail.len();
            state.preedit_spans = Some(vec![
                StyledSpan {
                    text: chosen.text.clone(),
                    highlight: true,
                    underline: false,
                },
                StyledSpan {
                    text: tail.to_string(),
                    highlight: false,
                    underline: true,
                },
            ]);
            state.preedit_cursor_byte = Some(cursor_byte);
            state.candidate_meaning = Self::focused_candidate_meaning(state);
            return;
        }
        state.preedit_spans = None;
        state.preedit_cursor_byte = None;
        state.candidate_meaning = Self::focused_candidate_meaning(state);
    }

    fn clear_translit_cache(state: &mut SessionState) {
        if let Some(obj) = state.custom_data.as_object_mut() {
            obj.remove("translit_hira");
            obj.remove("translit_ascii");
        }
    }

    fn ensure_translit_source_hira(state: &mut SessionState) -> String {
        if let Some(existing) = state
            .custom_data
            .get("translit_hira")
            .and_then(|v| v.as_str())
        {
            return existing.to_string();
        }
        let hira = to_hiragana(&state.preedit.text);
        if let Some(obj) = state.custom_data.as_object_mut() {
            obj.insert("translit_hira".into(), serde_json::json!(hira));
        }
        hira
    }

    fn ensure_translit_source_ascii(state: &mut SessionState) -> Option<String> {
        if let Some(v) = state.custom_data.get("translit_ascii") {
            return v.as_str().map(ToOwned::to_owned);
        }
        let ascii = state.typed_keys.clone();
        if let Some(obj) = state.custom_data.as_object_mut() {
            if let Some(ref a) = ascii {
                obj.insert("translit_ascii".into(), serde_json::json!(a));
            }
        }
        ascii
    }

    fn segments_from_locked_splits(text: &str, locked_splits: &[usize]) -> Vec<Segment> {
        let mut splits: Vec<usize> = locked_splits
            .iter()
            .copied()
            .filter(|&b| b > 0 && b <= text.len() && text.is_char_boundary(b))
            .collect();
        splits.sort_unstable();
        splits.dedup();
        let mut out = Vec::with_capacity(splits.len() + 1);
        let mut offset = 0usize;
        for b in splits {
            if b > offset {
                out.push(Segment {
                    reading: text[offset..b].to_string(),
                    start_byte: offset,
                    end_byte: b,
                    locked: true,
                });
                offset = b;
            }
        }
        if offset < text.len() {
            out.push(Segment {
                reading: text[offset..].to_string(),
                start_byte: offset,
                end_byte: text.len(),
                locked: false,
            });
        }
        out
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
        if new_end_byte == cur_end_byte {
            return Ok(());
        }

        // Lock boundaries up through active segment (including `full.len()` when merged to the end
        // so segmenters cannot immediately re-split the merged segment).
        let mut locked: Vec<usize> = state
            .segments
            .iter()
            .take(active)
            .map(|s| s.end_byte)
            .collect();
        locked.push(new_end_byte);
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
        if !state.slot_preedit.raw.is_empty() || !state.preedit.raw.is_empty() {
            Self::apply_preedit_edit(slots, state, PreeditOp::CommitRaw)?;
            let is_suggest = state.phase == SessionPhase::Composing;
            Self::resegment_and_convert(slots, state, is_suggest)?;
        }

        if state.phase == SessionPhase::Converting
            && state.segments.len() == 1
            && let Some(seg) = state.segments.first().cloned()
            && let Some(chosen) = state
                .segment_candidates
                .first()
                .and_then(|c| {
                    let idx = *state.selected_candidate.first().unwrap_or(&0);
                    c.get(idx)
                })
                .cloned()
            && !chosen.reading.is_empty()
            && chosen.reading.len() < seg.reading.len()
            && seg.reading.starts_with(&chosen.reading)
            && seg.reading.is_char_boundary(chosen.reading.len())
        {
            slots.converter.on_commit(&[CommittedSegment {
                reading: chosen.reading.clone(),
                surface: chosen.text.clone(),
            }])?;
            let rem = seg.reading[chosen.reading.len()..].to_string();
            let rem_chars = rem.chars().count();
            state.preedit = PreeditBuffer {
                raw: String::new(),
                text: rem,
                cursor_char: rem_chars,
            };
            state.slot_preedit = state.preedit.clone();
            state.locked_splits.clear();
            state.active_segment = 0;
            Self::resegment_and_convert(slots, state, false)?;
            return Ok(Some(chosen.text));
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
        } else if let Some(ref live) = state.live_commit_text {
            committed_text = live.clone();
            if !committed_text.is_empty() {
                committed_segments.push(CommittedSegment {
                    reading: state.preedit.text.clone(),
                    surface: committed_text.clone(),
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
                        meaning: None,
                        source: "mock".into(),
                        score: 1.0,
                        id: None,
                    });
                }
                cands.push(Candidate {
                    text: s.reading.clone(),
                    reading: s.reading.clone(),
                    comment: None,
                    meaning: None,
                    source: "echo".into(),
                    score: 0.1,
                    id: None,
                });
                seg_cands.push(cands);
            }
            Ok(ConvertOutput {
                segment_candidates: seg_cands,
                async_pending: false,
                ..Default::default()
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
            let mut active_start_byte = 0usize;
            let spans: Vec<StyledSpan> = state
                .segments
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let text = if state.phase == SessionPhase::Converting {
                        state
                            .segment_candidates
                            .get(i)
                            .and_then(|c| c.get(state.selected_candidate[i]))
                            .map(|c| c.text.clone())
                            .unwrap_or_else(|| s.reading.clone())
                    } else {
                        s.reading.clone()
                    };
                    if state.phase == SessionPhase::Converting && i < state.active_segment {
                        active_start_byte += text.len();
                    }
                    StyledSpan {
                        text,
                        highlight: state.phase == SessionPhase::Converting && i == state.active_segment,
                        underline: true,
                    }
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
                    cursor_byte: if state.phase == SessionPhase::Converting {
                        active_start_byte
                    } else {
                        0
                    },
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
            middlewares: MiddlewarePipeline::default(),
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
        assert_eq!(session.segments.len(), 1);
        assert_eq!(r1.client_preedit.unwrap().spans[0].text, "にほんごを");

        let r2 = Kernel::apply_intents(&slots, &mut session, &[Intent::StartConvert]).unwrap();
        assert_eq!(session.phase, SessionPhase::Converting);
        assert_eq!(session.segments.len(), 2);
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
                    meaning: None,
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
                    meaning: None,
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

    struct LiveMockPreedit;
    impl PreeditSlot for LiveMockPreedit {
        fn id(&self) -> &str {
            "mock.live_preedit"
        }
        fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer> {
            let mut next = state.clone();
            match op {
                PreeditOp::InsertChar(s) => {
                    let combined = format!("{}{}", next.raw, s);
                    match combined.as_str() {
                        "ka" => {
                            next.text.push('か');
                            next.raw.clear();
                        }
                        "na" => {
                            next.text.push('な');
                            next.raw.clear();
                        }
                        "k" | "n" => {
                            next.raw = combined;
                        }
                        _ => {
                            next.text.push_str(&combined);
                            next.raw.clear();
                        }
                    }
                    next.cursor_char = next.text.chars().count();
                }
                PreeditOp::CommitRaw => {
                    if next.raw == "n" {
                        next.text.push('ん');
                    } else {
                        next.text.push_str(&next.raw);
                    }
                    next.raw.clear();
                    next.cursor_char = next.text.chars().count();
                }
                _ => {}
            }
            Ok(next)
        }
    }

    struct LiveMockConverter;
    impl ConverterSlot for LiveMockConverter {
        fn id(&self) -> &str {
            "mock.live_converter"
        }
        fn convert(&self, req: &ConvertRequest) -> Result<ConvertOutput> {
            let full: String = req.segments.iter().map(|s| s.reading.as_str()).collect();
            let cands = if full == "かな" {
                vec![vec![
                    Candidate {
                        text: "仮名".into(),
                        reading: "かな".into(),
                        comment: None,
                        meaning: None,
                        source: "mock".into(),
                        score: 1.0,
                        id: Some(10),
                    },
                    Candidate {
                        text: "蚊".into(),
                        reading: "か".into(),
                        comment: Some("+な".into()),
                        meaning: None,
                        source: "mock".into(),
                        score: 0.9,
                        id: Some(11),
                    },
                ]]
            } else {
                req.segments
                    .iter()
                    .map(|s| {
                        vec![Candidate {
                            text: s.reading.clone(),
                            reading: s.reading.clone(),
                            comment: None,
                            meaning: None,
                            source: "mock".into(),
                            score: 0.5,
                            id: Some(0),
                        }]
                    })
                    .collect()
            };
            let live = if full == "か" { "蚊" } else if full == "かな" { "仮名" } else { full.as_str() };
            Ok(ConvertOutput {
                segment_candidates: cands,
                preedit_spans: Some(vec![StyledSpan {
                    text: live.to_string(),
                    highlight: false,
                    underline: true,
                }]),
                live_commit_text: Some(live.to_string()),
                prompt_hint: Some("Live".into()),
                ..Default::default()
            })
        }
    }

    #[test]
    fn open_pipeline_live_conversion_prefix_commit_and_translit() {
        let slots = ActiveSlots {
            keymap: Arc::new(MockKeymap),
            preedit: Arc::new(LiveMockPreedit),
            segmenter: Arc::new(MockSegmenter),
            converter: Arc::new(LiveMockConverter),
            layout: Arc::new(MockLayout),
            middlewares: MiddlewarePipeline::default(),
        };
        let mut s = SessionState::new(9);

        // Live conversion shows converted surface + pending raw consonant.
        for ch in ["k", "a", "n"] {
            Kernel::apply_intents(&slots, &mut s, &[Intent::InputChar { text: ch.into() }]).unwrap();
        }
        let spans = s.preedit_spans.as_ref().unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "蚊");
        assert_eq!(spans[1].text, "n");
        assert_eq!(s.typed_keys.as_deref(), Some("kan"));

        // Finish "a" -> "かな" live commits as "仮名".
        Kernel::apply_intents(&slots, &mut s, &[Intent::InputChar { text: "a".into() }]).unwrap();
        assert_eq!(s.live_commit_text.as_deref(), Some("仮名"));
        let r_live = Kernel::apply_intents(&slots, &mut s, &[Intent::CommitAll]).unwrap();
        assert_eq!(r_live.commit_text.as_deref(), Some("仮名"));
        assert_eq!(s.phase, SessionPhase::Idle);

        // Transliterate F7 -> F8 -> F10 -> F9 -> F6 preserves typed_keys and reading.
        for ch in ["k", "a", "n", "a"] {
            Kernel::apply_intents(&slots, &mut s, &[Intent::InputChar { text: ch.into() }]).unwrap();
        }
        Kernel::apply_intents(
            &slots,
            &mut s,
            &[Intent::Transliterate { target: crate::state::TranslitTarget::Katakana }],
        )
        .unwrap();
        assert_eq!(s.preedit.text, "カナ");
        Kernel::apply_intents(
            &slots,
            &mut s,
            &[Intent::Transliterate { target: crate::state::TranslitTarget::HalfKatakana }],
        )
        .unwrap();
        assert_eq!(s.preedit.text, "ｶﾅ");
        Kernel::apply_intents(
            &slots,
            &mut s,
            &[Intent::Transliterate { target: crate::state::TranslitTarget::HalfAlpha }],
        )
        .unwrap();
        assert_eq!(s.preedit.text, "kana");
        Kernel::apply_intents(
            &slots,
            &mut s,
            &[Intent::Transliterate { target: crate::state::TranslitTarget::Hiragana }],
        )
        .unwrap();
        assert_eq!(s.preedit.text, "かな");

        // Prefix candidate completion: select id 11 ("蚊", reading "か"), CommitAll keeps "な".
        Kernel::apply_intents(&slots, &mut s, &[Intent::StartConvert]).unwrap();
        Kernel::apply_intents(&slots, &mut s, &[Intent::SelectCandidateById { id: 11 }]).unwrap();
        let spans_prefix = s.preedit_spans.as_ref().unwrap();
        assert_eq!(spans_prefix[0].text, "蚊");
        assert_eq!(spans_prefix[1].text, "な");
        let r_prefix = Kernel::apply_intents(&slots, &mut s, &[Intent::CommitAll]).unwrap();
        assert_eq!(r_prefix.commit_text.as_deref(), Some("蚊"));
        assert_eq!(s.preedit.text, "な");
        assert_eq!(s.phase, SessionPhase::Converting);
    }

    #[test]
    fn move_segment_moves_preedit_cursor_byte_to_active_segment() {
        let slots = make_slots();
        let mut s = SessionState::new(10);
        Kernel::apply_intents(
            &slots,
            &mut s,
            &[
                Intent::InputChar { text: "に".into() },
                Intent::InputChar { text: "ほ".into() },
                Intent::InputChar { text: "ん".into() },
                Intent::InputChar { text: "ご".into() },
                Intent::InputChar { text: "を".into() },
                Intent::StartConvert,
            ],
        )
        .unwrap();
        assert_eq!(s.segments.len(), 2);
        let r0 = slots.layout.render(&s.snapshot()).unwrap();
        let p0 = r0.client_preedit.unwrap();
        assert!(p0.spans[0].highlight && !p0.spans[1].highlight);
        assert_eq!(p0.cursor_byte, 0);

        let r1 = Kernel::apply_intents(&slots, &mut s, &[Intent::MoveSegment { delta: 1 }]).unwrap();
        let p1 = r1.client_preedit.unwrap();
        assert!(!p1.spans[0].highlight && p1.spans[1].highlight);
        assert_eq!(p1.cursor_byte, p1.spans[0].text.len());
    }

    #[test]
    fn middleware_chain_executes_in_stack_order() {
        use crate::slots::MiddlewarePlugin;

        struct AddCandMw(&'static str);
        impl MiddlewarePlugin for AddCandMw {
            fn id(&self) -> &str {
                self.0
            }
            fn on_converter(
                &self,
                mut out: ConvertOutput,
                _req: &ConvertRequest,
                _state: &StateSnapshot,
            ) -> Result<ConvertOutput> {
                if let Some(first) = out.segment_candidates.first_mut() {
                    first.push(Candidate {
                        text: format!("extra-{}", self.0),
                        reading: "a".into(),
                        comment: None,
                        meaning: None,
                        source: self.0.into(),
                        score: 0.5,
                        id: None,
                    });
                }
                Ok(out)
            }
        }

        struct AuxSuffixMw(&'static str);
        impl MiddlewarePlugin for AuxSuffixMw {
            fn id(&self) -> &str {
                self.0
            }
            fn on_layout(
                &self,
                mut render: RenderSnapshot,
                _state: &StateSnapshot,
            ) -> Result<RenderSnapshot> {
                let cur = render.aux_up.unwrap_or_default();
                render.aux_up = Some(format!("{cur}[{}]", self.0));
                Ok(render)
            }
        }

        let mut slots = make_slots();
        slots.middlewares.converter = vec![Arc::new(AddCandMw("mw1")), Arc::new(AddCandMw("mw2"))];
        slots.middlewares.layout = vec![Arc::new(AuxSuffixMw("a")), Arc::new(AuxSuffixMw("b"))];

        let mut s = SessionState::new(11);
        let r = Kernel::apply_intents(
            &slots,
            &mut s,
            &[Intent::InputChar { text: "a".into() }, Intent::StartConvert],
        )
        .unwrap();
        let cands = r.candidates.unwrap().items;
        let texts: Vec<&str> = cands.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["a", "extra-mw1", "extra-mw2"]);
        assert_eq!(r.aux_up.as_deref(), Some("[a][b]"));
    }

    #[test]
    fn preedit_middleware_does_not_desync_stateful_preedit_slot() {
        use crate::slots::MiddlewarePlugin;

        // Stateful preedit expecting untouched previous output ("at" + "o" -> "あと").
        struct StickyPreedit;
        impl PreeditSlot for StickyPreedit {
            fn id(&self) -> &str {
                "sticky"
            }
            fn apply_edit(&self, state: &PreeditBuffer, op: PreeditOp) -> Result<PreeditBuffer> {
                let PreeditOp::InsertChar(ch) = op else {
                    return Ok(state.clone());
                };
                let next_text = match (state.text.as_str(), ch.as_str()) {
                    ("", "a") => "あ".into(),
                    ("あ", "t") => "at".into(),
                    ("at", "o") => "あと".into(),
                    _ => format!("{}{}", state.text, ch),
                };
                Ok(PreeditBuffer {
                    raw: String::new(),
                    cursor_char: next_text.chars().count(),
                    text: next_text,
                })
            }
        }

        struct CapMw;
        impl MiddlewarePlugin for CapMw {
            fn id(&self) -> &str {
                "cap"
            }
            fn on_preedit(&self, mut buf: PreeditBuffer, _state: &StateSnapshot) -> Result<PreeditBuffer> {
                if buf.text == "at" {
                    buf.text = "At".into();
                }
                Ok(buf)
            }
        }

        let mut slots = make_slots();
        slots.preedit = Arc::new(StickyPreedit);
        slots.middlewares.preedit = vec![Arc::new(CapMw)];

        let mut s = SessionState::new(12);
        Kernel::apply_intents(&slots, &mut s, &[Intent::InputChar { text: "a".into() }]).unwrap();
        Kernel::apply_intents(&slots, &mut s, &[Intent::InputChar { text: "t".into() }]).unwrap();
        assert_eq!(s.preedit.text, "At");

        // Next 'o' must still feed "at" (not "At") to StickyPreedit -> yields "あと"!
        Kernel::apply_intents(&slots, &mut s, &[Intent::InputChar { text: "o".into() }]).unwrap();
        assert_eq!(s.preedit.text, "あと");
    }

    #[test]
    fn expand_segment_to_end_merges_all_segments_into_one() {
        let slots = make_slots();
        let mut s = SessionState::new(13);
        for ch in ["に", "ほ", "ん", "ご", "を"] {
            Kernel::apply_intents(&slots, &mut s, &[Intent::InputChar { text: ch.into() }]).unwrap();
        }
        Kernel::apply_intents(&slots, &mut s, &[Intent::StartConvert]).unwrap();
        // MockSegmenter splits "にほんごを" into ["にほんご", "を"].
        assert_eq!(s.segments.len(), 2);

        // Expanding segment 0 to the end must lock the full span into 1 segment instead of re-splitting.
        Kernel::apply_intents(&slots, &mut s, &[Intent::ResizeSegment { delta: 1 }]).unwrap();
        assert_eq!(s.segments.len(), 1);
        assert_eq!(s.segments[0].reading, "にほんごを");

        // Shrinking afterwards still splits cleanly.
        Kernel::apply_intents(&slots, &mut s, &[Intent::ResizeSegment { delta: -2 }]).unwrap();
        assert_eq!(s.segments.len(), 2);
        assert_eq!(s.segments[0].reading, "にほん");
        assert_eq!(s.segments[1].reading, "ごを");
    }
}
