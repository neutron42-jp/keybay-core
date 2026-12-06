import type {
  Candidate,
  ConvertOutput,
  ConvertRequest,
  HostContext,
  MiddlewarePlugin,
  StateSnapshot,
} from '../../types/keybay';

const EMOJI_MAP: Record<string, string[]> = {
  ねこ: ['🐱', '🐈'],
  いぬ: ['🐶', '🐕'],
  わら: ['😂', '🤣'],
  くさ: ['🌱', '😂'],
  ほし: ['⭐', '🌟'],
  はーと: ['❤️', '💖'],
  あめ: ['☔', '🌧️'],
  はれ: ['☀️'],
  ゆき: ['❄️', '⛄'],
  さくら: ['🌸'],
  ひ: ['🔥'],
  みず: ['💧'],
  おんがく: ['🎵', '🎶'],
  めも: ['📝'],
  かぎ: ['🔑'],
  ちぇっく: ['✅'],
  おっけー: ['👌', '🙆'],
};

export const manifest = {
  id: 'builtin.mw-emoji-candidates',
  name: 'Emoji Candidates',
  version: '0.1.0',
  provides: [],
  hooks: ['converter'],
  defaultPriority: 500,
  configSchema: {
    plugin_id: 'builtin.mw-emoji-candidates',
    display_name: 'Emoji Candidates',
    description: 'Append or prepend emoji candidates matching segment readings',
    fields: [
      {
        key: 'position',
        label: 'Position',
        spec: {
          kind: 'select',
          options: [
            { value: 'append', label: 'Append' },
            { value: 'prepend', label: 'Prepend' },
          ],
          default: 'append',
        },
      },
    ],
  },
};

export function apply(ctx: HostContext): MiddlewarePlugin {
  const prepend = String(ctx.config.position ?? 'append') === 'prepend';

  return {
    onConverter(out: ConvertOutput, req: ConvertRequest, _state: StateSnapshot): ConvertOutput {
      const next = out.segment_candidates.map((cands, idx) => {
        const reading = req.segments[idx]?.reading ?? '';
        const emojis = EMOJI_MAP[reading];
        if (!emojis || emojis.length === 0) return cands;
        const extras: Candidate[] = emojis.map((em) => ({
          text: em,
          reading,
          comment: 'Emoji',
          source: 'emoji',
          score: prepend ? 10 : 0.1,
        }));
        return prepend ? [...extras, ...cands] : [...cands, ...extras];
      });
      return {
        ...out,
        segment_candidates: next,
      };
    },
  };
}
