import type {
  LayoutHint,
  PreeditRender,
  StateSnapshot,
  StyledSpan,
} from '../../types/keybay';

export const MODE_LABELS: Record<string, string> = {
  Hiragana: 'あ',
  Katakana: 'ア',
  HalfKatakana: 'ｱ',
  FullAlpha: 'Ａ',
  HalfAlpha: 'A',
  Direct: '_A',
};

export function utf8ByteLen(s: string): number {
  let bytes = 0;
  for (let i = 0; i < s.length; i++) {
    const code = s.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i++;
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

export function decideLayoutHint(
  layoutMode: string,
  items: { text: string; comment?: string | null }[],
  verticalThreshold = 5,
): LayoutHint {
  if (layoutMode === 'vertical') return 'Vertical';
  if (layoutMode === 'horizontal') return 'Horizontal';
  const hasComments = items.some((c) => Boolean(c.comment));
  const hasLong = items.some((c) => Array.from(c.text).length > 8);
  return items.length >= verticalThreshold || hasComments || hasLong ? 'Vertical' : 'Horizontal';
}

export function buildPreeditRender(
  state: StateSnapshot,
  opts?: { showSegmentFallback?: boolean },
): PreeditRender | null {
  const spans = state.preedit_spans ?? [];
  if (spans.length > 0) {
    return {
      spans,
      cursor_byte: state.preedit_cursor_byte ?? 0,
    };
  }
  if (opts?.showSegmentFallback && state.phase === 'Converting' && state.segments.length > 0) {
    const segSpans: StyledSpan[] = [];
    let activeStartByte = 0;
    for (let i = 0; i < state.segments.length; i++) {
      const seg = state.segments[i];
      const cands = state.segment_candidates[i] || [];
      const selIdx = state.selected_candidate[i] ?? 0;
      const surface = cands[selIdx]?.text ?? seg.reading;
      if (i < state.active_segment) {
        activeStartByte += utf8ByteLen(surface);
      }
      segSpans.push({
        text: surface,
        highlight: i === state.active_segment,
        underline: i !== state.active_segment,
      });
    }
    return { spans: segSpans, cursor_byte: activeStartByte };
  }
  if (state.preedit.text.length === 0 && state.preedit.raw.length === 0) {
    return null;
  }
  const chars = Array.from(state.preedit.text);
  const cur = Math.max(0, Math.min(chars.length, state.preedit.cursor_char ?? chars.length));
  const before = chars.slice(0, cur).join('');
  const after = chars.slice(cur).join('');
  const display = before + state.preedit.raw + after;
  return {
    spans: [{ text: display, highlight: false, underline: true }],
    cursor_byte: utf8ByteLen(before + state.preedit.raw),
  };
}

export function getModeLabel(mode: StateSnapshot['mode']): string {
  return typeof mode === 'string' ? MODE_LABELS[mode] ?? mode : 'あ';
}

export type LabelStyle = 'backend' | 'numbers' | 'asdf' | 'none';

export function buildCandidateLabels(
  itemCount: number,
  pageSize: number,
  labelStyle: LabelStyle,
  state: StateSnapshot,
  hideWhenUnfocused = false,
): string[] {
  const paging = state.candidate_paging;
  const backendLabels = paging?.selection_labels ?? [];
  const asdf = 'asdfghjkl'.split('');

  if (hideWhenUnfocused && paging?.unfocused && backendLabels.length === 0) {
    return Array(itemCount).fill('');
  }

  return Array.from({ length: itemCount }, (_, i) => {
    const slot = i % Math.max(1, pageSize);
    if (labelStyle === 'none') return '';
    if (labelStyle === 'asdf') return `${asdf[slot] ?? slot + 1}. `;
    if (labelStyle === 'numbers') return `${slot + 1}. `;
    if (backendLabels.length > 0) {
      const sc = backendLabels[i];
      return sc && sc.length > 0 ? `${sc}. ` : '';
    }
    if (paging?.numbered === false) return '';
    return `${slot + 1}. `;
  });
}

export function formatCandidateCounter(state: StateSnapshot): string | null {
  const items = state.segment_candidates[state.active_segment] || [];
  if (items.length === 0) return null;
  const paging = state.candidate_paging;
  if (paging?.unfocused) return null;
  const curIdx = state.selected_candidate[state.active_segment] ?? 0;
  const globalIdx = (paging?.page_offset ?? 0) + curIdx + 1;
  const total = paging?.total_count ?? items.length;
  if (total <= 0) return null;
  return `${globalIdx}/${total}`;
}

export function formatReadingPreview(state: StateSnapshot): string | null {
  const rp = state.reading_preview;
  if (rp) {
    const combined = rp.focus ? `${rp.before}[${rp.focus}]${rp.after}` : `${rp.before}${rp.after}`;
    if (combined.length > 0) return combined;
  }
  const segReading = state.segments.map((s) => s.reading).join('');
  if (segReading.length > 0) return segReading;
  if (state.typed_keys && state.typed_keys.length > 0) return state.typed_keys;
  return null;
}
