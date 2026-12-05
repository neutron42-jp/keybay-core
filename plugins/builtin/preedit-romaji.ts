import type { HostContext, PreeditBuffer, PreeditPlugin } from '../../types/keybay';

const ROMAJI_TABLE: Record<string, string> = {
  a: 'あ', i: 'い', u: 'う', e: 'え', o: 'お',
  ka: 'か', ki: 'き', ku: 'く', ke: 'け', ko: 'こ',
  sa: 'さ', si: 'し', shi: 'し', su: 'す', se: 'せ', so: 'そ',
  ta: 'た', ti: 'ち', chi: 'ち', tu: 'つ', tsu: 'つ', te: 'て', to: 'と',
  na: 'な', ni: 'に', nu: 'ぬ', ne: 'ね', no: 'の',
  ha: 'は', hi: 'ひ', hu: 'ふ', fu: 'ふ', he: 'へ', ho: 'ほ',
  ma: 'ま', mi: 'み', mu: 'む', me: 'め', mo: 'も',
  ya: 'や', yu: 'ゆ', yo: 'よ',
  ra: 'ら', ri: 'り', ru: 'る', re: 'れ', ro: 'ろ',
  wa: 'わ', wi: 'うぃ', we: 'うぇ', wo: 'を',
  nn: 'ん', xn: 'ん', "n'": 'ん',
  ga: 'が', gi: 'ぎ', gu: 'ぐ', ge: 'げ', go: 'ご',
  za: 'ざ', zi: 'じ', ji: 'じ', zu: 'ず', ze: 'ぜ', zo: 'ぞ',
  da: 'だ', di: 'ぢ', du: 'づ', de: 'で', do: 'ど',
  ba: 'ば', bi: 'び', bu: 'ぶ', be: 'べ', bo: 'ぼ',
  pa: 'ぱ', pi: 'ぴ', pu: 'ぷ', pe: 'ぺ', po: 'ぽ',
  kya: 'きゃ', kyi: 'きぃ', kyu: 'きゅ', kye: 'きぇ', kyo: 'きょ',
  sha: 'しゃ', sya: 'しゃ', shu: 'しゅ', syu: 'しゅ', she: 'しぇ', sye: 'しぇ', sho: 'しょ', syo: 'しょ',
  cha: 'ちゃ', tya: 'ちゃ', chu: 'ちゅ', tyu: 'ちゅ', che: 'ちぇ', tye: 'ちぇ', cho: 'ちょ', tyo: 'ちょ',
  nya: 'にゃ', nyi: 'にぃ', nyu: 'にゅ', nye: 'にぇ', nyo: 'にょ',
  hya: 'ひゃ', hyi: 'ひぃ', hyu: 'ひゅ', hye: 'ひぇ', hyo: 'ひょ',
  mya: 'みゃ', myi: 'みぃ', myu: 'みゅ', mye: 'みぇ', myo: 'みょ',
  rya: 'りゃ', ryi: 'りぃ', ryu: 'りゅ', rye: 'りぇ', ryo: 'りょ',
  gya: 'ぎゃ', gyi: 'ぎぃ', gyu: 'ぎゅ', gye: 'ぎぇ', gyo: 'ぎょ',
  ja: 'じゃ', jya: 'じゃ', zya: 'じゃ', ju: 'じゅ', jyu: 'じゅ', zyu: 'じゅ', je: 'じぇ', jye: 'じぇ', zye: 'じぇ', jo: 'じょ', jyo: 'じょ', zyo: 'じょ',
  bya: 'びゃ', byi: 'びぃ', byu: 'びゅ', bye: 'びぇ', byo: 'びょ',
  pya: 'ぴゃ', pyi: 'ぴぃ', pyu: 'ぴゅ', pye: 'ぴぇ', pyo: 'ぴょ',
  fa: 'ふぁ', fi: 'ふぃ', fe: 'ふぇ', fo: 'ふぉ',
  va: 'ヴぁ', vi: 'ヴぃ', vu: 'ヴ', ve: 'ヴぇ', vo: 'ヴぉ',
  xa: 'ぁ', xi: 'ぃ', xu: 'ぅ', xe: 'ぇ', xo: 'ぉ',
  la: 'ぁ', li: 'ぃ', lu: 'ぅ', le: 'ぇ', lo: 'ぉ',
  xya: 'ゃ', xyu: 'ゅ', xyo: 'ょ',
  lya: 'ゃ', lyu: 'ゅ', lyo: 'ょ',
  xtu: 'っ', ltu: 'っ', xtsu: 'っ', ltsu: 'っ',
  '-': 'ー', ',': '、', '.': '。', '[': '「', ']': '」', '/': '・',
};

const PREFIXES = new Set<string>();
for (const k of Object.keys(ROMAJI_TABLE)) {
  for (let i = 1; i < k.length; i++) {
    PREFIXES.add(k.slice(0, i));
  }
}

export const manifest = {
  id: 'builtin.preedit-romaji',
  name: 'Romaji Preedit',
  version: '0.1.0',
  provides: ['preedit'],
  configSchema: {
    plugin_id: 'builtin.preedit-romaji',
    display_name: 'Romaji Preedit',
    fields: [
      {
        key: 'convert_trailing_n',
        label: 'Convert Trailing "n" to "ん" on Convert / Commit',
        spec: { kind: 'toggle', default: true },
      },
    ],
  },
};

export function apply(ctx: HostContext): PreeditPlugin {
  const convertTrailingN = ctx.config.convert_trailing_n !== false;

  function insertAtCursor(text: string, cursor: number, inserted: string): { text: string; cursor: number } {
    const chars = Array.from(text);
    const insChars = Array.from(inserted);
    const pos = Math.max(0, Math.min(cursor, chars.length));
    chars.splice(pos, 0, ...insChars);
    return { text: chars.join(''), cursor: pos + insChars.length };
  }

  function processRomaji(state: PreeditBuffer, ch: string): PreeditBuffer {
    let raw = state.raw + ch.toLowerCase();
    let text = state.text;
    let cursor = state.cursor_char;

    while (raw.length > 0) {
      if (ROMAJI_TABLE[raw]) {
        const res = insertAtCursor(text, cursor, ROMAJI_TABLE[raw]);
        text = res.text;
        cursor = res.cursor;
        raw = '';
        break;
      }
      // Sokuon (double consonant other than 'n')
      if (raw.length >= 2 && raw[0] === raw[1] && /[a-z]/.test(raw[0]) && raw[0] !== 'n') {
        const res = insertAtCursor(text, cursor, 'っ');
        text = res.text;
        cursor = res.cursor;
        raw = raw.slice(1);
        continue;
      }
      // 'n' followed by non-vowel / non-y / non-n becomes 'ん'
      if (raw.length >= 2 && raw[0] === 'n' && !'aiueoyn\''.includes(raw[1])) {
        const res = insertAtCursor(text, cursor, 'ん');
        text = res.text;
        cursor = res.cursor;
        raw = raw.slice(1);
        continue;
      }
      if (PREFIXES.has(raw)) {
        break;
      }
      // Flush first char if it cannot form a valid prefix
      const head = raw[0];
      raw = raw.slice(1);
      const res = insertAtCursor(text, cursor, head);
      text = res.text;
      cursor = res.cursor;
    }

    return { raw, text, cursor_char: cursor };
  }

  return {
    applyEdit(state: PreeditBuffer, op: { type: string; value?: unknown }): PreeditBuffer {
      switch (op.type) {
        case 'InsertChar': {
          const s = String(op.value ?? '');
          let cur = { ...state };
          for (const ch of Array.from(s)) {
            if (/^[A-Z]$/.test(ch)) {
              if (cur.raw === 'n' && convertTrailingN) {
                const res = insertAtCursor(cur.text, cur.cursor_char, 'ん');
                cur = { raw: '', text: res.text, cursor_char: res.cursor };
              }
              const res = insertAtCursor(cur.text, cur.cursor_char, cur.raw + ch);
              cur = { raw: '', text: res.text, cursor_char: res.cursor };
            } else {
              cur = processRomaji(cur, ch);
            }
          }
          return cur;
        }
        case 'Backspace': {
          if (state.raw.length > 0) {
            return { ...state, raw: state.raw.slice(0, -1) };
          }
          if (state.cursor_char > 0) {
            const chars = Array.from(state.text);
            const pos = Math.min(state.cursor_char, chars.length);
            chars.splice(pos - 1, 1);
            return { raw: '', text: chars.join(''), cursor_char: pos - 1 };
          }
          return state;
        }
        case 'Delete': {
          const chars = Array.from(state.text);
          if (state.cursor_char < chars.length) {
            chars.splice(state.cursor_char, 1);
            return { ...state, text: chars.join('') };
          }
          return state;
        }
        case 'MoveCursor': {
          const delta = Number(op.value ?? 0);
          let next = { ...state };
          if (next.raw === 'n' && convertTrailingN) {
            const res = insertAtCursor(next.text, next.cursor_char, 'ん');
            next = { raw: '', text: res.text, cursor_char: res.cursor };
          } else {
            next.raw = '';
          }
          const len = Array.from(next.text).length;
          next.cursor_char = Math.max(0, Math.min(len, next.cursor_char + delta));
          return next;
        }
        case 'CommitRaw': {
          if (state.raw === 'n' && convertTrailingN) {
            const res = insertAtCursor(state.text, state.cursor_char, 'ん');
            return { raw: '', text: res.text, cursor_char: res.cursor };
          }
          if (state.raw.length > 0) {
            const res = insertAtCursor(state.text, state.cursor_char, state.raw);
            return { raw: '', text: res.text, cursor_char: res.cursor };
          }
          return state;
        }
        case 'Clear':
          return { raw: '', text: '', cursor_char: 0 };
        default:
          return state;
      }
    },
  };
}
