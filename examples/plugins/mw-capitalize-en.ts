import type {
  HostContext,
  MiddlewarePlugin,
  PreeditBuffer,
  StateSnapshot,
} from '../../types/keybay';

export const manifest = {
  id: 'example.mw-capitalize-en',
  name: 'Capitalize English',
  version: '0.1.0',
  provides: [],
  hooks: ['preedit'],
  defaultPriority: 500,
  configSchema: {
    plugin_id: 'example.mw-capitalize-en',
    display_name: 'Capitalize English',
    description: 'Capitalize detected English words between Preedit and Segmenter',
    fields: [
      {
        key: 'style',
        label: 'Case Style',
        spec: {
          kind: 'select',
          options: [
            { value: 'title', label: 'First Letter' },
            { value: 'upper', label: 'ALL CAPS' },
          ],
          default: 'title',
        },
      },
      {
        key: 'min_length',
        label: 'Min Length',
        spec: { kind: 'int_range', min: 1, max: 10, step: 1, default: 3 },
      },
    ],
  },
};

export function apply(ctx: HostContext): MiddlewarePlugin {
  const style = String(ctx.config.style ?? 'title');
  const minLen = Math.max(1, Math.min(10, Number(ctx.config.min_length ?? 3)));

  return {
    onPreedit(buf: PreeditBuffer, _state: StateSnapshot): PreeditBuffer {
      if (!buf.text) {
        return buf;
      }
      const nextText = buf.text.replace(/[A-Za-z][A-Za-z0-9_-]*/g, (tok: string) => {
        if (tok.length < minLen) {
          return tok;
        }
        if (style === 'upper') {
          return tok.toUpperCase();
        }
        return tok.charAt(0).toUpperCase() + tok.slice(1);
      });
      if (nextText === buf.text) {
        return buf;
      }
      return {
        ...buf,
        text: nextText,
      };
    },
  };
}
