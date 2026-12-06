export type SlotKind = 'keymap' | 'preedit' | 'segmenter' | 'converter' | 'layout';

export type MiddlewareHook =
  | 'raw_key'
  | 'keymap'
  | 'preedit'
  | 'segmenter'
  | 'convert_request'
  | 'converter'
  | 'layout';

export interface Modifiers {
  shift: boolean;
  ctrl: boolean;
  alt: boolean;
  super: boolean;
}

export interface RawKeyEvent {
  keysym: number;
  keycode: number;
  modifiers: Modifiers;
  isRelease: boolean;
  isRepeat: boolean;
  timestampMs: number;
  utf8: string;
}

export type InputMode =
  | 'Hiragana'
  | 'Katakana'
  | 'HalfKatakana'
  | 'FullAlpha'
  | 'HalfAlpha'
  | 'Direct'
  | { Custom: string };
export type SessionPhase = 'Idle' | 'Composing' | 'Converting';
export type TranslitTarget = 'Hiragana' | 'Katakana' | 'HalfKatakana' | 'FullAlpha' | 'HalfAlpha';

export interface PreeditBuffer {
  raw: string;
  text: string;
  cursor_char: number;
}

export interface Segment {
  reading: string;
  start_byte: number;
  end_byte: number;
  locked: boolean;
}

export interface Candidate {
  text: string;
  reading: string;
  comment?: string | null;
  source: string;
  score: number;
  id?: number | null;
}

export interface ReadingPreview {
  before: string;
  focus: string;
  after: string;
}

export interface CandidatePagingInfo {
  total_count?: number | null;
  page_offset: number;
  has_prev?: boolean | null;
  has_next?: boolean | null;
  footer_label?: string | null;
  unfocused?: boolean;
  selection_labels?: string[];
  numbered?: boolean | null;
}

export interface StateSnapshot {
  session_id: number;
  epoch: number;
  phase: SessionPhase;
  mode: InputMode;
  preedit: PreeditBuffer;
  preedit_spans?: StyledSpan[] | null;
  preedit_cursor_byte?: number | null;
  segments: Segment[];
  active_segment: number;
  segment_candidates: Candidate[][];
  selected_candidate: number[];
  page_size: number;
  candidate_paging?: CandidatePagingInfo | null;
  reading_preview?: ReadingPreview | null;
  typed_keys?: string | null;
  prompt_hint?: string | null;
  candidate_meaning?: string | null;
  mode_popup_ms?: number | null;
  surrounding_text?: string | null;
  surrounding_cursor: number;
  custom_data: Record<string, unknown>;
  mode_changed?: boolean;
}

export type Intent =
  | { type: 'ImeOn' }
  | { type: 'ImeOff' }
  | { type: 'ImeToggle' }
  | { type: 'InputChar'; text: string }
  | { type: 'RawKey'; key: RawKeyEvent }
  | { type: 'InsertSpace'; halfwidth?: boolean }
  | { type: 'Backspace' }
  | { type: 'Delete' }
  | { type: 'MoveCursor'; delta: number }
  | { type: 'CursorHome' }
  | { type: 'CursorEnd' }
  | { type: 'StartConvert' }
  | { type: 'PredictAndConvert' }
  | { type: 'NextCandidate' }
  | { type: 'PrevCandidate' }
  | { type: 'SelectCandidate'; index: number }
  | { type: 'SelectPageCandidate'; page_index: number }
  | { type: 'SelectCandidateById'; id: number }
  | { type: 'NextPage' }
  | { type: 'PrevPage' }
  | { type: 'MoveSegment'; delta: number }
  | { type: 'FocusFirstSegment' }
  | { type: 'FocusLastSegment' }
  | { type: 'ResizeSegment'; delta: number }
  | { type: 'CommitAll' }
  | { type: 'CommitFirstSegment' }
  | { type: 'CommitRaw' }
  | { type: 'CommitText'; text: string }
  | { type: 'Cancel' }
  | { type: 'ClearAll' }
  | { type: 'Undo' }
  | { type: 'Reconvert' }
  | { type: 'Transliterate'; target: TranslitTarget }
  | { type: 'SetMode'; mode: InputMode }
  | { type: 'SetCustomState'; data: Record<string, unknown> }
  | { type: 'NoOp' };

export type KeymapAction =
  | { type: 'PassThrough' }
  | { type: 'Consumed'; intents: Intent[] };

export type LayoutHint = 'NotSet' | 'Vertical' | 'Horizontal';

export interface StyledSpan {
  text: string;
  highlight: boolean;
  underline: boolean;
}

export interface PreeditRender {
  spans: StyledSpan[];
  cursor_byte: number;
}

export interface CandidateListRender {
  items: Candidate[];
  cursor_index: number | null;
  page_size: number;
  layout_hint: LayoutHint;
  selection_labels: string[];
  total_count?: number | null;
  page_offset?: number;
  has_prev?: boolean | null;
  has_next?: boolean | null;
}

export interface RenderSnapshot {
  consumed: boolean;
  commit_text?: string | null;
  client_preedit?: PreeditRender | null;
  popup_preedit?: PreeditRender | null;
  aux_up?: string | null;
  aux_down?: string | null;
  aux_auto_hide_ms?: number;
  candidates?: CandidateListRender | null;
  epoch: number;
}

export type ConfigFieldKind =
  | { kind: 'toggle'; default: boolean }
  | { kind: 'int_range'; min: number; max: number; step: number; default: number }
  | { kind: 'float_range'; min: number; max: number; step: number; default: number }
  | { kind: 'select'; options: { value: string; label: string }[]; default: string }
  | { kind: 'text'; default: string }
  | { kind: 'file_path'; default: string }
  | { kind: 'keybind'; default: string };

export interface ConfigField {
  key: string;
  label: string;
  description?: string;
  scope?: 'slot' | 'module';
  spec: ConfigFieldKind;
}

export interface CustomAction {
  id: string;
  label: string;
  description?: string;
  scope?: 'slot' | 'module';
}

export interface ConfigSchema {
  plugin_id: string;
  display_name: string;
  description?: string;
  fields: ConfigField[];
  custom_actions?: CustomAction[];
}

export interface PluginManifest {
  id: string;
  name: string;
  version: string;
  provides: SlotKind[];
  hooks?: MiddlewareHook[];
  defaultPriority?: number;
  configSchema: ConfigSchema;
}

export interface HostContext {
  readonly config: Record<string, unknown>;
  effect(cleanup: () => void): void;
  log(level: 'trace' | 'debug' | 'info' | 'warn' | 'error', message: string): void;
  wasmCall(moduleId: string, op: string, payloadJson: string): string;
  nativeCall(serviceId: string, method: string, payloadJson: string): string;
}

export interface KeymapPlugin {
  handleKey(key: RawKeyEvent, state: StateSnapshot): KeymapAction;
}

export interface PreeditPlugin {
  applyEdit(state: PreeditBuffer, op: { type: string; value?: unknown }): PreeditBuffer;
}

export interface SegmenterPlugin {
  segment(text: string, cursorByte: number, lockedSplits: number[]): Segment[];
}

export interface ConverterPlugin {
  convert(req: {
    segments: Segment[];
    active_segment: number;
    surrounding_text?: string | null;
    surrounding_cursor: number;
    epoch: number;
    is_suggest: boolean;
  }): {
    segment_candidates: Candidate[][];
    async_pending?: boolean;
    candidate_paging?: CandidatePagingInfo | null;
    preedit_spans?: StyledSpan[] | null;
    preedit_cursor_byte?: number | null;
    live_commit_text?: string | null;
    reading_preview?: ReadingPreview | null;
    typed_keys?: string | null;
    prompt_hint?: string | null;
    candidate_meaning?: string | null;
    page_size?: number | null;
  };
  onCommit?(committed: { reading: string; surface: string }[]): void;
}

export interface LayoutPlugin {
  render(state: StateSnapshot): RenderSnapshot;
}

export interface ConvertOutput {
  segment_candidates: Candidate[][];
  async_pending?: boolean;
  candidate_paging?: CandidatePagingInfo | null;
  preedit_spans?: StyledSpan[] | null;
  preedit_cursor_byte?: number | null;
  live_commit_text?: string | null;
  reading_preview?: ReadingPreview | null;
  typed_keys?: string | null;
  prompt_hint?: string | null;
  candidate_meaning?: string | null;
  page_size?: number | null;
}

export interface ConvertRequest {
  segments: Segment[];
  active_segment: number;
  surrounding_text?: string | null;
  surrounding_cursor: number;
  epoch: number;
  is_suggest: boolean;
  mode?: InputMode;
}

export interface MiddlewarePlugin {
  onRawKey?(key: RawKeyEvent, state: StateSnapshot): RawKeyEvent;
  onKeymap?(action: KeymapAction, state: StateSnapshot): KeymapAction;
  onPreedit?(buf: PreeditBuffer, state: StateSnapshot): PreeditBuffer;
  onSegmenter?(segments: Segment[], state: StateSnapshot): Segment[];
  onConvertRequest?(req: ConvertRequest, state: StateSnapshot): ConvertRequest;
  onConverter?(out: ConvertOutput, req: ConvertRequest, state: StateSnapshot): ConvertOutput;
  onLayout?(render: RenderSnapshot, state: StateSnapshot): RenderSnapshot;
}
