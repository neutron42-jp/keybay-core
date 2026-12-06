import type {
  ConvertOutput,
  ConvertRequest,
  HostContext,
  MiddlewarePlugin,
  StateSnapshot,
} from '../../types/keybay';

export const manifest = {
  id: 'builtin.mw-cand-dedup',
  name: 'Deduplicate Candidates',
  version: '0.1.0',
  provides: [],
  hooks: ['converter'],
  defaultPriority: 900,
  configSchema: {
    plugin_id: 'builtin.mw-cand-dedup',
    display_name: 'Deduplicate Candidates',
    description: 'Remove duplicate candidate texts per segment keeping highest priority',
    fields: [],
  },
};

export function apply(_ctx: HostContext): MiddlewarePlugin {
  return {
    onConverter(out: ConvertOutput, _req: ConvertRequest, _state: StateSnapshot): ConvertOutput {
      const deduped = out.segment_candidates.map((cands) => {
        const seen = new Set<string>();
        const filtered = [];
        for (const c of cands) {
          if (!seen.has(c.text)) {
            seen.add(c.text);
            filtered.push(c);
          }
        }
        return filtered;
      });
      return {
        ...out,
        segment_candidates: deduped,
      };
    },
  };
}
