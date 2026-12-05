import type { LayoutHint, PreeditRender, StateSnapshot, StyledSpan } from '../../types/keybay';

export const MODE_LABELS: Record<string, string> = {
  Hiragana: 'あ',
  Katakana: 'ア',
  HalfKatakana: 'ｱ',
  FullAlpha: 'Ａ',
  HalfAlpha: 'A',
  Direct: '_A',
};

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

export function buildPreeditRender(state: StateSnapshot): PreeditRender | null {
  const spans: StyledSpan[] = state.preedit_spans ?? [];
  const cursorByte = state.preedit_cursor_byte ?? 0;
  const hasPreedit = spans.length > 0 || state.preedit.text.length > 0;
  if (!hasPreedit) return null;
  return {
    spans:
      spans.length > 0
        ? spans
        : [{ text: state.preedit.text + state.preedit.raw, highlight: false, underline: true }],
    cursor_byte: cursorByte,
  };
}

export function getModeLabel(mode: StateSnapshot['mode']): string {
  return typeof mode === 'string' ? MODE_LABELS[mode] ?? mode : 'あ';
}
