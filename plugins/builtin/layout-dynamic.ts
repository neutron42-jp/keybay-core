import type { HostContext, LayoutHint, LayoutPlugin, RenderSnapshot, StateSnapshot, StyledSpan } from '../../types/keybay';

export const manifest = {
  id: 'builtin.layout-dynamic',
  name: 'Dynamic InputPanel Layout',
  version: '0.1.0',
  provides: ['layout'],
  configSchema: {
    plugin_id: 'builtin.layout-dynamic',
    display_name: 'Dynamic Layout',
    description: 'Controls automatic horizontal/vertical switching, page size, labels, and Aux display',
    fields: [
      {
        key: 'layout_mode',
        label: 'Candidate List Orientation',
        spec: {
          kind: 'select',
          options: [
            { value: 'auto', label: 'Auto (Horizontal for short, Vertical for long/annotated)' },
            { value: 'horizontal', label: 'Always Horizontal' },
            { value: 'vertical', label: 'Always Vertical' },
          ],
          default: 'auto',
        },
      },
      {
        key: 'page_size',
        label: 'Candidates Per Page',
        spec: { kind: 'int_range', min: 3, max: 9, step: 1, default: 9 },
      },
      {
        key: 'auto_vertical_min_items',
        label: 'Auto Vertical Candidate Threshold',
        spec: { kind: 'int_range', min: 2, max: 12, step: 1, default: 5 },
      },
      {
        key: 'label_style',
        label: 'Selection Label Style',
        spec: {
          kind: 'select',
          options: [
            { value: 'numbers', label: '1..9' },
            { value: 'asdf', label: 'a,s,d,f,g,h,j,k,l' },
            { value: 'none', label: 'Hidden' },
          ],
          default: 'numbers',
        },
      },
      {
        key: 'preedit_mode',
        label: 'Preedit Display Target',
        spec: {
          kind: 'select',
          options: [
            { value: 'inline', label: 'Inline in Application (ClientPreedit)' },
            { value: 'popup', label: 'Input Panel Popup (Preedit)' },
            { value: 'both', label: 'Both' },
          ],
          default: 'inline',
        },
      },
      {
        key: 'show_aux',
        label: 'Show Mode & Hints in AuxUp / AuxDown',
        spec: { kind: 'toggle', default: true },
      },
    ],
  },
};

export function apply(ctx: HostContext): LayoutPlugin {
  const layoutMode = String(ctx.config.layout_mode ?? 'auto');
  const pageSize = Math.max(1, Math.min(9, Number(ctx.config.page_size ?? 9)));
  const verticalThreshold = Number(ctx.config.auto_vertical_min_items ?? 5);
  const labelStyle = String(ctx.config.label_style ?? 'numbers');
  const preeditMode = String(ctx.config.preedit_mode ?? 'inline');
  const showAux = ctx.config.show_aux !== false;

  function makeLabels(): string[] {
    if (labelStyle === 'none') return Array(pageSize).fill('');
    if (labelStyle === 'asdf') return 'asdfghjkl'.split('').slice(0, pageSize);
    return Array.from({ length: pageSize }, (_, i) => String(i + 1));
  }

  function decideHint(items: { text: string; comment?: string | null }[]): LayoutHint {
    if (layoutMode === 'vertical') return 'Vertical';
    if (layoutMode === 'horizontal') return 'Horizontal';
    const hasComments = items.some((c) => Boolean(c.comment));
    const hasLong = items.some((c) => Array.from(c.text).length > 8);
    if (items.length >= verticalThreshold || hasLong || hasComments) {
      return 'Vertical';
    }
    return 'Horizontal';
  }

  return {
    render(state: StateSnapshot): RenderSnapshot {
      if (state.phase === 'Idle') {
        return { consumed: true, epoch: state.epoch };
      }

      const spans: StyledSpan[] = [];
      let cursorByte = 0;

      if (state.preedit_spans && state.preedit_spans.length > 0) {
        for (const sp of state.preedit_spans) {
          spans.push(sp);
        }
        cursorByte = state.preedit_cursor_byte ?? 0;
      } else if (state.phase === 'Converting' && state.segments.length > 0) {
        for (let i = 0; i < state.segments.length; i++) {
          const seg = state.segments[i];
          const cands = state.segment_candidates[i] || [];
          const selIdx = state.selected_candidate[i] ?? 0;
          const surface = cands[selIdx]?.text ?? seg.reading;
          spans.push({
            text: surface,
            highlight: i === state.active_segment,
            underline: i !== state.active_segment,
          });
        }
      } else {
        const display = state.preedit.text + state.preedit.raw;
        if (display.length > 0) {
          spans.push({ text: display, highlight: false, underline: true });
        }
        const beforeCursor = Array.from(state.preedit.text).slice(0, state.preedit.cursor_char).join('');
        cursorByte = utf8ByteLen(beforeCursor) + utf8ByteLen(state.preedit.raw);
      }

      const preeditRender = { spans, cursor_byte: cursorByte };
      const clientPreedit = preeditMode === 'inline' || preeditMode === 'both' ? preeditRender : null;
      const popupPreedit = preeditMode === 'popup' || preeditMode === 'both' ? preeditRender : null;

      let candidatesRender = null;
      let auxUp: string | null = null;
      let auxDown: string | null = null;

      if (state.phase === 'Converting') {
        const items = state.segment_candidates[state.active_segment] || [];
        const curIdx = state.selected_candidate[state.active_segment] ?? 0;
        if (items.length > 0) {
          const paging = state.candidate_paging;
          candidatesRender = {
            items,
            cursor_index: paging?.unfocused ? null : curIdx,
            page_size: pageSize,
            layout_hint: decideHint(items),
            selection_labels: makeLabels(),
            total_count: paging?.total_count ?? null,
            page_offset: paging?.page_offset ?? 0,
            has_prev: paging?.has_prev ?? null,
            has_next: paging?.has_next ?? null,
          };
        }
        if (showAux) {
          auxUp = `[${state.mode === 'Direct' ? 'A' : 'あ'}] 文節 ${state.active_segment + 1}/${Math.max(1, state.segments.length)} (${curIdx + 1}/${items.length})`;
          auxDown = 'Space/↓:候補  ←/→:文節移動  Shift+←/→:文節伸縮  Enter:確定';
        }
      } else if (showAux && state.phase === 'Composing') {
        auxUp = `[${state.mode === 'Direct' ? 'A' : 'あ'}]`;
      }

      return {
        consumed: true,
        client_preedit: clientPreedit,
        popup_preedit: popupPreedit,
        aux_up: auxUp,
        aux_down: auxDown,
        candidates: candidatesRender,
        epoch: state.epoch,
      };
    },
  };
}

function utf8ByteLen(s: string): number {
  let bytes = 0;
  for (let i = 0; i < s.length; i++) {
    const code = s.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i++;
    } else bytes += 3;
  }
  return bytes;
}
