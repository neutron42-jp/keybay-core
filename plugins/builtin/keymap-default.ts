import type { HostContext, KeymapAction, KeymapPlugin, RawKeyEvent, StateSnapshot } from '../../types/keybay';

const KEYSYM = {
  BackSpace: 0xff08,
  Tab: 0xff09,
  Return: 0xff0d,
  Escape: 0xff1b,
  Delete: 0xffff,
  Home: 0xff50,
  Left: 0xff51,
  Up: 0xff52,
  Right: 0xff53,
  Down: 0xff54,
  PageUp: 0xff55,
  PageDown: 0xff56,
  End: 0xff57,
  ShiftL: 0xffe1,
  ShiftR: 0xffe2,
  Space: 0x0020,
} as const;

export const manifest = {
  id: 'builtin.keymap-default',
  name: 'Default Japanese Keymap',
  version: '0.1.0',
  provides: ['keymap'],
  configSchema: {
    plugin_id: 'builtin.keymap-default',
    display_name: 'Default Keymap',
    description: 'Controls Space, arrow navigation, single Shift tap, SandS, and label keys',
    fields: [
      {
        key: 'shift_tap_toggle',
        label: 'Toggle Direct / Hiragana on Single Shift Tap',
        spec: { kind: 'toggle', default: true },
      },
      {
        key: 'shift_tap_max_ms',
        label: 'Shift Tap Window (ms)',
        spec: { kind: 'int_range', min: 80, max: 600, step: 10, default: 250 },
      },
      {
        key: 'sands',
        label: 'SandS (Hold Space as Shift)',
        spec: { kind: 'toggle', default: false },
      },
      {
        key: 'space_behavior',
        label: 'Space Key Behavior During Conversion',
        spec: {
          kind: 'select',
          options: [
            { value: 'next_candidate', label: 'Next Candidate' },
            { value: 'next_page', label: 'Next Page' },
          ],
          default: 'next_candidate',
        },
      },
      {
        key: 'label_select_keys',
        label: 'Commit Candidate by Label Key',
        spec: {
          kind: 'select',
          options: [
            { value: 'numbers', label: 'Digits (1-9)' },
            { value: 'asdf', label: 'Home Row (a,s,d,f,g,h,j,k,l)' },
            { value: 'off', label: 'Disabled' },
          ],
          default: 'numbers',
        },
      },
      {
        key: 'zenkaku_space',
        label: 'Insert Fullwidth Space When Idle',
        spec: { kind: 'toggle', default: true },
      },
    ],
  },
};

export function apply(ctx: HostContext): KeymapPlugin {
  const cfg = ctx.config;
  const shiftTapToggle = cfg.shift_tap_toggle !== false;
  const shiftTapMaxMs = Number(cfg.shift_tap_max_ms ?? 250);
  const sands = cfg.sands === true;
  const spaceBehavior = String(cfg.space_behavior ?? 'next_candidate');
  const labelMode = String(cfg.label_select_keys ?? 'numbers');
  const zenkakuSpace = cfg.zenkaku_space !== false;

  let shiftDownAt: number | null = null;
  let otherKeyWhileShift = false;
  let spaceDownAt: number | null = null;
  let spaceUsedAsMod = false;

  ctx.effect(() => {
    shiftDownAt = null;
    spaceDownAt = null;
  });

  function isShiftKey(sym: number): boolean {
    return sym === KEYSYM.ShiftL || sym === KEYSYM.ShiftR;
  }

  function resolveLabelIndex(utf8: string): number {
    if (labelMode === 'numbers' && utf8.length === 1 && utf8 >= '1' && utf8 <= '9') {
      return Number(utf8) - 1;
    }
    if (labelMode === 'asdf') {
      const idx = 'asdfghjkl'.indexOf(utf8.toLowerCase());
      if (idx !== -1) return idx;
    }
    return -1;
  }

  return {
    handleKey(key: RawKeyEvent, state: StateSnapshot): KeymapAction {
      const sym = key.keysym;

      // Shift tap tracking
      if (isShiftKey(sym)) {
        if (!key.isRelease) {
          if (!key.isRepeat) {
            shiftDownAt = key.timestampMs;
            otherKeyWhileShift = false;
          }
          return { type: 'PassThrough' };
        } else {
          const pressedAt = shiftDownAt;
          shiftDownAt = null;
          if (
            shiftTapToggle &&
            pressedAt !== null &&
            !otherKeyWhileShift &&
            key.timestampMs - pressedAt <= shiftTapMaxMs &&
            state.phase === 'Idle'
          ) {
            const nextMode = state.mode === 'Direct' ? 'Hiragana' : 'Direct';
            return {
              type: 'Consumed',
              intents: [{ type: 'SetMode', mode: nextMode }],
            };
          }
          return { type: 'PassThrough' };
        }
      }

      if (shiftDownAt !== null && !key.isRelease) {
        otherKeyWhileShift = true;
      }

      // Optional SandS handling
      if (sands && sym === KEYSYM.Space && !key.modifiers.ctrl && !key.modifiers.alt) {
        if (!key.isRelease) {
          if (spaceDownAt === null) {
            spaceDownAt = key.timestampMs;
            spaceUsedAsMod = false;
          }
          return { type: 'Consumed', intents: [{ type: 'NoOp' }] };
        } else {
          const usedAsMod = spaceUsedAsMod;
          spaceDownAt = null;
          spaceUsedAsMod = false;
          if (usedAsMod) {
            return { type: 'Consumed', intents: [{ type: 'NoOp' }] };
          }
          // Fall through as a Space tap!
        }
      } else if (key.isRelease) {
        return { type: 'PassThrough' };
      }

      const effectiveShift =
        key.modifiers.shift || (sands && spaceDownAt !== null && sym !== KEYSYM.Space);
      if (sands && spaceDownAt !== null && sym !== KEYSYM.Space && !key.isRelease) {
        spaceUsedAsMod = true;
      }

      if (state.mode === 'Direct') {
        return { type: 'PassThrough' };
      }

      // Ctrl/Alt/Super combinations pass through unless handled explicitly
      if (key.modifiers.ctrl || key.modifiers.alt || key.modifiers.super) {
        if (key.modifiers.ctrl && (key.utf8 === 'm' || key.utf8 === 'M') && state.phase !== 'Idle') {
          return { type: 'Consumed', intents: [{ type: 'CommitAll' }] };
        }
        return { type: 'PassThrough' };
      }

      // Space
      if (sym === KEYSYM.Space) {
        if (state.phase === 'Idle') {
          if (effectiveShift) {
            return { type: 'Consumed', intents: [{ type: 'CommitText', text: ' ' }] };
          }
          return {
            type: 'Consumed',
            intents: [{ type: 'CommitText', text: zenkakuSpace ? '　' : ' ' }],
          };
        }
        if (state.phase === 'Composing') {
          return { type: 'Consumed', intents: [{ type: 'StartConvert' }] };
        }
        if (state.phase === 'Converting') {
          if (effectiveShift) {
            return { type: 'Consumed', intents: [{ type: 'PrevCandidate' }] };
          }
          return {
            type: 'Consumed',
            intents: [
              { type: spaceBehavior === 'next_page' ? 'NextPage' : 'NextCandidate' },
            ],
          };
        }
      }

      // Navigation & Editing when active
      if (state.phase !== 'Idle') {
        if (sym === KEYSYM.Return) {
          return { type: 'Consumed', intents: [{ type: 'CommitAll' }] };
        }
        if (sym === KEYSYM.Escape) {
          return { type: 'Consumed', intents: [{ type: 'Cancel' }] };
        }
        if (sym === KEYSYM.BackSpace) {
          return { type: 'Consumed', intents: [{ type: 'Backspace' }] };
        }
        if (sym === KEYSYM.Delete) {
          return { type: 'Consumed', intents: [{ type: 'Delete' }] };
        }
        if (sym === KEYSYM.Tab) {
          return {
            type: 'Consumed',
            intents: [{ type: effectiveShift ? 'PrevCandidate' : 'NextCandidate' }],
          };
        }
        if (sym === KEYSYM.Up) {
          if (state.phase === 'Converting') {
            return { type: 'Consumed', intents: [{ type: 'PrevCandidate' }] };
          }
          return { type: 'Consumed', intents: [{ type: 'NoOp' }] };
        }
        if (sym === KEYSYM.Down) {
          return {
            type: 'Consumed',
            intents: [
              { type: state.phase === 'Composing' ? 'StartConvert' : 'NextCandidate' },
            ],
          };
        }
        if (sym === KEYSYM.PageUp) {
          return { type: 'Consumed', intents: [{ type: 'PrevPage' }] };
        }
        if (sym === KEYSYM.PageDown) {
          return { type: 'Consumed', intents: [{ type: 'NextPage' }] };
        }
        if (sym === KEYSYM.Home) {
          return {
            type: 'Consumed',
            intents: [
              { type: state.phase === 'Converting' ? 'FocusFirstSegment' : 'CursorHome' },
            ],
          };
        }
        if (sym === KEYSYM.End) {
          return {
            type: 'Consumed',
            intents: [
              { type: state.phase === 'Converting' ? 'FocusLastSegment' : 'CursorEnd' },
            ],
          };
        }
        if (sym === KEYSYM.Left) {
          if (state.phase === 'Converting') {
            return {
              type: 'Consumed',
              intents: [
                effectiveShift
                  ? { type: 'ResizeSegment', delta: -1 }
                  : { type: 'MoveSegment', delta: -1 },
              ],
            };
          }
          return { type: 'Consumed', intents: [{ type: 'MoveCursor', delta: -1 }] };
        }
        if (sym === KEYSYM.Right) {
          if (state.phase === 'Converting') {
            return {
              type: 'Consumed',
              intents: [
                effectiveShift
                  ? { type: 'ResizeSegment', delta: 1 }
                  : { type: 'MoveSegment', delta: 1 },
              ],
            };
          }
          return { type: 'Consumed', intents: [{ type: 'MoveCursor', delta: 1 }] };
        }

        if (state.phase === 'Converting') {
          const pageIdx = resolveLabelIndex(key.utf8);
          if (pageIdx >= 0) {
            return {
              type: 'Consumed',
              intents: [
                { type: 'SelectPageCandidate', page_index: pageIdx },
                { type: 'CommitFirstSegment' },
              ],
            };
          }
        }
      }

      // Printable characters
      if (key.utf8 && key.utf8.length > 0 && !isControlChar(key.utf8)) {
        const ch = effectiveShift && key.utf8.length === 1 ? key.utf8.toUpperCase() : key.utf8;
        return {
          type: 'Consumed',
          intents: [{ type: 'InputChar', text: ch }],
        };
      }

      return { type: 'PassThrough' };
    },
  };
}

function isControlChar(s: string): boolean {
  const code = s.codePointAt(0) ?? 0;
  return code < 0x20 || code === 0x7f;
}
