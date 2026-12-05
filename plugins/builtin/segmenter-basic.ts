import type { HostContext, Segment, SegmenterPlugin } from '../../types/keybay';

const PARTICLES = ['は', 'が', 'を', 'に', 'と', 'で', 'の', 'も'];
const NO_HEAD_CHARS = new Set(['ん', 'っ', 'ー', 'ゃ', 'ゅ', 'ょ', 'ぁ', 'ぃ', 'ぅ', 'ぇ', 'ぉ']);

export const manifest = {
  id: 'builtin.segmenter-basic',
  name: 'Basic Rule Segmenter',
  version: '0.1.0',
  provides: ['segmenter'],
  configSchema: {
    plugin_id: 'builtin.segmenter-basic',
    display_name: 'Basic Segmenter',
    fields: [
      {
        key: 'split_particles',
        label: 'Split Segments After Common Particles',
        spec: { kind: 'toggle', default: true },
      },
    ],
  },
};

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

export function apply(ctx: HostContext): SegmenterPlugin {
  const splitParticles = ctx.config.split_particles !== false;

  return {
    segment(text: string, _cursorByte: number, lockedSplits: number[]): Segment[] {
      const totalBytes = utf8ByteLen(text);
      if (totalBytes === 0) return [];

      const lockedSet = new Set(lockedSplits.filter((b) => b > 0 && b < totalBytes));
      const splits = new Set<number>(lockedSet);
      const maxLocked = lockedSplits.length > 0 ? Math.max(...lockedSplits) : 0;

      if (splitParticles) {
        let byteOffset = 0;
        const chars = Array.from(text);
        for (let i = 0; i < chars.length; i++) {
          const ch = chars[i];
          const chBytes = utf8ByteLen(ch);
          const nextByte = byteOffset + chBytes;
          const nextCh = chars[i + 1];
          if (
            nextByte > maxLocked &&
            nextByte < totalBytes &&
            i > 0 &&
            PARTICLES.includes(ch) &&
            (!nextCh || !NO_HEAD_CHARS.has(nextCh))
          ) {
            splits.add(nextByte);
          }
          byteOffset = nextByte;
        }
      }

      const sorted = Array.from(splits).sort((a, b) => a - b);
      const segments: Segment[] = [];

      // Map byte boundaries back to JS string chunks safely
      const chars = Array.from(text);
      let curByte = 0;
      let startByte = 0;
      let buf = '';
      let splitIdx = 0;

      for (const ch of chars) {
        buf += ch;
        curByte += utf8ByteLen(ch);
        if (splitIdx < sorted.length && curByte >= sorted[splitIdx]) {
          segments.push({
            reading: buf,
            start_byte: startByte,
            end_byte: curByte,
            locked: lockedSet.has(curByte),
          });
          startByte = curByte;
          buf = '';
          while (splitIdx < sorted.length && sorted[splitIdx] <= curByte) {
            splitIdx++;
          }
        }
      }

      if (buf.length > 0) {
        segments.push({
          reading: buf,
          start_byte: startByte,
          end_byte: curByte,
          locked: false,
        });
      }

      return segments;
    },
  };
}
