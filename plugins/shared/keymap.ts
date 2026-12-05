import type { InputMode, KeymapAction, RawKeyEvent, StateSnapshot } from '../../types/keybay';

export const KEYSYM_BY_NAME: Record<string, number> = {
  space: 0x0020,
  backspace: 0xff08,
  tab: 0xff09,
  return: 0xff0d,
  enter: 0xff0d,
  escape: 0xff1b,
  esc: 0xff1b,
  kanji: 0xff21,
  muhenkan: 0xff22,
  henkan: 0xff23,
  hiragana: 0xff25,
  katakana: 0xff26,
  hiragana_katakana: 0xff27,
  zenkaku: 0xff28,
  hankaku: 0xff29,
  zenkaku_hankaku: 0xff2a,
  hankaku_zenkaku: 0xff2a,
  eisu_toggle: 0xff30,
  eisu: 0xff30,
  home: 0xff50,
  left: 0xff51,
  up: 0xff52,
  right: 0xff53,
  down: 0xff54,
  page_up: 0xff55,
  pageup: 0xff55,
  page_down: 0xff56,
  pagedown: 0xff56,
  end: 0xff57,
  insert: 0xff63,
  delete: 0xffff,
  del: 0xffff,
  f1: 0xffbe,
  f2: 0xffbf,
  f3: 0xffc0,
  f4: 0xffc1,
  f5: 0xffc2,
  f6: 0xffc3,
  f7: 0xffc4,
  f8: 0xffc5,
  f9: 0xffc6,
  f10: 0xffc7,
  f11: 0xffc8,
  f12: 0xffc9,
  f13: 0xffca,
  shift_l: 0xffe1,
  shift_r: 0xffe2,
};

export interface ParsedCombo {
  shift: boolean;
  ctrl: boolean;
  alt: boolean;
  superKey: boolean;
  keysym: number;
  tapOnly: boolean;
}

export function parseComboList(raw: unknown): ParsedCombo[] {
  const s = String(raw ?? '').trim();
  if (!s) return [];
  const out: ParsedCombo[] = [];
  for (const part of s.split(',')) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    const tokens = trimmed.split('+').map((t) => t.trim().toLowerCase());
    let shift = false;
    let ctrl = false;
    let alt = false;
    let superKey = false;
    let tapOnly = false;
    let keyName = '';

    for (let i = 0; i < tokens.length; i++) {
      const t = tokens[i];
      if (t === 'tap') {
        tapOnly = true;
      } else if (i < tokens.length - 1 && (t === 'shift' || t === 's')) {
        shift = true;
      } else if (i < tokens.length - 1 && (t === 'ctrl' || t === 'control' || t === 'c')) {
        ctrl = true;
      } else if (i < tokens.length - 1 && (t === 'alt' || t === 'a' || t === 'meta')) {
        alt = true;
      } else if (i < tokens.length - 1 && (t === 'super' || t === 'win' || t === 'mod4')) {
        superKey = true;
      } else {
        keyName = t;
      }
    }

    if (!keyName && shift) {
      keyName = 'shift_l';
      shift = false;
    }

    let keysym = KEYSYM_BY_NAME[keyName] ?? 0;
    if (keysym === 0 && keyName.length === 1) {
      keysym = keyName.charCodeAt(0);
    }
    if (keysym !== 0) {
      out.push({ shift, ctrl, alt, superKey, keysym, tapOnly });
    }
  }
  return out;
}

export function normalizedSym(key: RawKeyEvent): number {
  const s = key.keysym;
  if (s >= 0x41 && s <= 0x5a) return s + 0x20;
  if (s === 0xfe20) return 0xff09; // ISO_Left_Tab -> Tab
  return s;
}

export function matchesCombo(key: RawKeyEvent, combos: ParsedCombo[], effectiveShift: boolean): boolean {
  const sym = normalizedSym(key);
  for (const c of combos) {
    if (c.tapOnly) continue;
    if (
      c.keysym === sym &&
      c.shift === effectiveShift &&
      c.ctrl === key.modifiers.ctrl &&
      c.alt === key.modifiers.alt &&
      c.superKey === key.modifiers.super
    ) {
      return true;
    }
  }
  return false;
}

export function matchesTapCombo(sym: number, combos: ParsedCombo[]): boolean {
  for (const c of combos) {
    if (!c.tapOnly) continue;
    if (c.keysym === sym || ((c.keysym === 0xffe1 || c.keysym === 0xffe2) && (sym === 0xffe1 || sym === 0xffe2))) {
      return true;
    }
  }
  return false;
}

export function isStandaloneModifier(sym: number): boolean {
  return (sym >= 0xffe3 && sym <= 0xffee) || sym === 0xfe03 || sym === 0xff7e || sym === 0xff7f;
}

export interface ModifierPreprocessResult {
  action?: KeymapAction;
  effectiveShift: boolean;
}

export interface ModifierTracker {
  reset(): void;
  process(
    key: RawKeyEvent,
    imeOnCombos: ParsedCombo[],
    imeOffCombos: ParsedCombo[],
    imeToggleCombos: ParsedCombo[],
  ): ModifierPreprocessResult;
}

export function createModifierTracker(
  shiftTapAction: string,
  shiftTapMaxMs: number,
  sands: boolean,
): ModifierTracker {
  let shiftDownAt: number | null = null;
  let otherKeyWhileShift = false;
  let spaceDownAt: number | null = null;
  let spaceUsedAsMod = false;

  return {
    reset() {
      shiftDownAt = null;
      spaceDownAt = null;
    },
    process(key, imeOnCombos, imeOffCombos, imeToggleCombos): ModifierPreprocessResult {
      const sym = key.keysym;

      if (sym === 0xffe1 || sym === 0xffe2) {
        if (!key.isRelease) {
          if (!key.isRepeat) {
            shiftDownAt = key.timestampMs;
            otherKeyWhileShift = false;
          }
          return { action: { type: 'PassThrough' }, effectiveShift: false };
        }
        const pressedAt = shiftDownAt;
        shiftDownAt = null;
        if (pressedAt !== null && !otherKeyWhileShift && key.timestampMs - pressedAt <= shiftTapMaxMs) {
          if (matchesTapCombo(sym, imeToggleCombos) || shiftTapAction === 'ime_toggle') {
            return { action: { type: 'Consumed', intents: [{ type: 'ImeToggle' }] }, effectiveShift: false };
          }
          if (matchesTapCombo(sym, imeOnCombos) || shiftTapAction === 'ime_on') {
            return { action: { type: 'Consumed', intents: [{ type: 'ImeOn' }] }, effectiveShift: false };
          }
          if (matchesTapCombo(sym, imeOffCombos) || shiftTapAction === 'ime_off') {
            return { action: { type: 'Consumed', intents: [{ type: 'ImeOff' }] }, effectiveShift: false };
          }
        }
        return { action: { type: 'PassThrough' }, effectiveShift: false };
      }

      if (shiftDownAt !== null && !key.isRelease) {
        otherKeyWhileShift = true;
      }

      if (isStandaloneModifier(sym)) {
        return { action: { type: 'PassThrough' }, effectiveShift: false };
      }

      if (sands && sym === 0x0020 && !key.modifiers.ctrl && !key.modifiers.alt) {
        if (!key.isRelease) {
          if (spaceDownAt === null) {
            spaceDownAt = key.timestampMs;
            spaceUsedAsMod = false;
          }
          return { action: { type: 'Consumed', intents: [{ type: 'NoOp' }] }, effectiveShift: false };
        }
        const used = spaceUsedAsMod;
        spaceDownAt = null;
        spaceUsedAsMod = false;
        if (used) {
          return { action: { type: 'Consumed', intents: [{ type: 'NoOp' }] }, effectiveShift: false };
        }
      } else if (key.isRelease) {
        return { action: { type: 'PassThrough' }, effectiveShift: false };
      }

      const effectiveShift = key.modifiers.shift || (sands && spaceDownAt !== null && sym !== 0x0020);
      if (sands && spaceDownAt !== null && sym !== 0x0020 && !key.isRelease) {
        spaceUsedAsMod = true;
      }

      return { effectiveShift };
    },
  };
}

export function handleGlobalImeBindings(
  key: RawKeyEvent,
  state: StateSnapshot,
  effectiveShift: boolean,
  imeOnCombos: ParsedCombo[],
  imeOffCombos: ParsedCombo[],
  imeToggleCombos: ParsedCombo[],
): KeymapAction | null {
  if (matchesCombo(key, imeToggleCombos, effectiveShift)) {
    return { type: 'Consumed', intents: [{ type: 'ImeToggle' }] };
  }
  if (matchesCombo(key, imeOnCombos, effectiveShift) && state.mode === 'Direct') {
    return { type: 'Consumed', intents: [{ type: 'ImeOn' }] };
  }
  if (matchesCombo(key, imeOffCombos, effectiveShift)) {
    return state.mode !== 'Direct'
      ? { type: 'Consumed', intents: [{ type: 'ImeOff' }] }
      : { type: 'PassThrough' };
  }
  return null;
}

export function modeLabel(mode: InputMode): string {
  const MAP: Record<string, string> = {
    Hiragana: 'あ',
    Katakana: 'ア',
    HalfKatakana: 'ｱ',
    FullAlpha: 'Ａ',
    HalfAlpha: 'A',
    Direct: '_A',
  };
  return typeof mode === 'string' ? MAP[mode] ?? mode : 'あ';
}
