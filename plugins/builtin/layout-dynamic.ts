import type {
  CandidateListRender,
  HostContext,
  LayoutPlugin,
  RenderSnapshot,
  StateSnapshot,
} from '../../types/keybay';
import {
  type LabelStyle,
  buildCandidateLabels,
  buildPreeditRender,
  decideLayoutHint,
  formatCandidateCounter,
  getModeLabel,
} from 'keybay/shared/layout';

export const manifest = {
  id: 'builtin.layout-dynamic',
  name: 'Dynamic InputPanel Layout',
  version: '0.1.0',
  provides: ['layout'],
  configSchema: {
    plugin_id: 'builtin.layout-dynamic',
    display_name: 'Dynamic Layout',
    description:
      'Adaptive Horizontal/Vertical switching, configurable labels (1..9 / asdf), popup preedit, and semantic hints',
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
            { value: 'backend', label: 'Backend Default (shortcuts / numbering)' },
            { value: 'numbers', label: '1..9' },
            { value: 'asdf', label: 'a,s,d,f,g,h,j,k,l' },
            { value: 'none', label: 'Hidden' },
          ],
          default: 'backend',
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
        label: 'Show Segment / Counter & Hints in Aux',
        spec: { kind: 'toggle', default: true },
      },
      {
        key: 'show_mode_popup',
        label: 'Show Mode Indicator Popup on Mode Switch',
        spec: { kind: 'toggle', default: true },
      },
    ],
  },
};

export function apply(ctx: HostContext): LayoutPlugin {
  const layoutMode = String(ctx.config.layout_mode ?? 'auto');
  const pageSize = Math.max(1, Math.min(9, Number(ctx.config.page_size ?? 9)));
  const verticalThreshold = Number(ctx.config.auto_vertical_min_items ?? 5);
  const labelStyle = String(ctx.config.label_style ?? 'backend') as LabelStyle;
  const preeditMode = String(ctx.config.preedit_mode ?? 'inline');
  const showAux = ctx.config.show_aux !== false;
  const showModePopup = ctx.config.show_mode_popup !== false;

  return {
    render(state: StateSnapshot): RenderSnapshot {
      const preeditRender = buildPreeditRender(state, { showSegmentFallback: true });
      const hasPreedit = preeditRender !== null;

      const items = state.segment_candidates[state.active_segment] || [];
      const curIdx = state.selected_candidate[state.active_segment] ?? 0;
      const paging = state.candidate_paging;
      const effectivePageSize = pageSize || state.page_size || 9;

      let candidatesRender: CandidateListRender | null = null;
      if (items.length > 0) {
        candidatesRender = {
          items,
          cursor_index: paging?.unfocused ? null : curIdx,
          page_size: effectivePageSize,
          layout_hint: decideLayoutHint(layoutMode, items, verticalThreshold),
          selection_labels: buildCandidateLabels(items.length, effectivePageSize, labelStyle, state),
          total_count: paging?.total_count ?? null,
          page_offset: paging?.page_offset ?? 0,
          has_prev: paging?.has_prev ?? null,
          has_next: paging?.has_next ?? null,
        };
      }

      let auxUp: string | null = null;
      let auxDown: string | null = null;
      let auxAutoHideMs = 0;
      const modeName = getModeLabel(state.mode);
      const nativePopupMs = state.mode_popup_ms ?? 0;

      if (showAux && state.phase !== 'Idle') {
        const counter = formatCandidateCounter(state);
        const segPart =
          state.phase === 'Converting' && state.segments.length > 1
            ? ` ${state.active_segment + 1}/${state.segments.length}`
            : '';
        if (counter) {
          auxUp = `[${modeName}${segPart} (${counter})]`;
        } else if (paging?.footer_label) {
          auxUp = `[${paging.footer_label}]`;
        } else {
          auxUp = `[${modeName}${segPart}]`;
        }

        const downParts = [state.typed_keys, state.prompt_hint, state.candidate_meaning].filter(
          (v): v is string => typeof v === 'string' && v.length > 0,
        );
        if (downParts.length > 0) {
          auxDown = downParts.join('  ');
        }
      } else if (showModePopup && !hasPreedit && (nativePopupMs > 0 || state.mode_changed)) {
        auxUp = modeName;
        auxAutoHideMs = nativePopupMs > 0 ? nativePopupMs : 1200;
      }

      if (state.phase === 'Idle' && !auxUp && !auxDown && !candidatesRender && !preeditRender) {
        return { consumed: true, epoch: state.epoch };
      }

      return {
        consumed: true,
        client_preedit: preeditMode === 'inline' || preeditMode === 'both' ? preeditRender : null,
        popup_preedit: preeditMode === 'popup' || preeditMode === 'both' ? preeditRender : null,
        aux_up: auxUp,
        aux_down: auxDown,
        aux_auto_hide_ms: auxAutoHideMs,
        candidates: candidatesRender,
        epoch: state.epoch,
      };
    },
  };
}
