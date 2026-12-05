import type { Candidate, ConverterPlugin, HostContext, Segment } from '../../types/keybay';

const MINI_DICT: Record<string, { text: string; comment?: string }[]> = {
  にほんご: [{ text: '日本語', comment: '名詞' }],
  にほん: [{ text: '日本', comment: '固有名詞' }, { text: '二本' }],
  へんかん: [{ text: '変換', comment: 'サ変名詞' }, { text: '返還' }],
  きーぼーど: [{ text: 'キーボード' }],
  てすと: [{ text: 'テスト' }],
  かんじ: [{ text: '漢字', comment: '名詞' }, { text: '感じ' }, { text: '幹事' }],
  きょう: [{ text: '今日', comment: '名詞' }, { text: '京' }],
  あした: [{ text: '明日', comment: '名詞' }],
  わたし: [{ text: '私', comment: '代名詞' }],
  ぼく: [{ text: '僕', comment: '代名詞' }],
  ねこ: [{ text: '猫', comment: '名詞' }],
  いぬ: [{ text: '犬', comment: '名詞' }],
};

function hiraganaToKatakana(input: string): string {
  let out = '';
  for (const ch of Array.from(input)) {
    const code = ch.codePointAt(0)!;
    if (code >= 0x3041 && code <= 0x3096) {
      out += String.fromCodePoint(code + 0x60);
    } else {
      out += ch;
    }
  }
  return out;
}

export const manifest = {
  id: 'builtin.converter-basic',
  name: 'Basic Fallback Converter',
  version: '0.1.0',
  provides: ['converter'],
  configSchema: {
    plugin_id: 'builtin.converter-basic',
    display_name: 'Basic Fallback Converter',
    description: 'Built-in fallback dictionary & katakana converter (can be swapped for Mozc or Hazkey)',
    fields: [
      {
        key: 'include_katakana',
        label: 'Include Katakana Candidates',
        spec: { kind: 'toggle', default: true },
      },
    ],
  },
};

export function apply(ctx: HostContext): ConverterPlugin {
  const includeKatakana = ctx.config.include_katakana !== false;

  return {
    convert(req: { segments: Segment[] }) {
      const segment_candidates: Candidate[][] = req.segments.map((seg) => {
        const list: Candidate[] = [];
        const dictHits = MINI_DICT[seg.reading] || [];
        dictHits.forEach((hit, idx) => {
          list.push({
            text: hit.text,
            reading: seg.reading,
            comment: hit.comment ?? null,
            source: 'builtin-dict',
            score: 1.0 - idx * 0.05,
          });
        });

        list.push({
          text: seg.reading,
          reading: seg.reading,
          comment: null,
          source: 'hiragana',
          score: 0.2,
        });

        if (includeKatakana) {
          const kata = hiraganaToKatakana(seg.reading);
          if (kata !== seg.reading) {
            list.push({
              text: kata,
              reading: seg.reading,
              comment: 'カタカナ',
              source: 'katakana',
              score: 0.1,
            });
          }
        }
        return list;
      });

      return { segment_candidates, async_pending: false };
    },
    onCommit(committed) {
      ctx.log('debug', `committed ${committed.length} segment(s)`);
    },
  };
}
