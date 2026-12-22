// Wire types, matching docs/API.md (real captured payloads).

export type WsEvent =
  | {
      type: 'partial' | 'final';
      session: string;
      channel: string;
      speaker: string;
      t_start_ms: number;
      t_end_ms: number;
      text: string;
      latency_ms?: number;
    }
  | { type: 'partial_cleared'; session: string; channel: string }
  | { type: 'vu'; session: string; channel: string; rms: number }
  | { type: 'model_download_started'; session: string; model: string; size_mb: number }
  | {
      type: 'model_download_progress';
      session: string;
      model: string;
      done_mb: number;
      size_mb: number;
    }
  | { type: 'session_started'; session: string; title: string; stt_provider: string }
  | { type: 'session_stopped'; session: string }
  | { type: 'session_updated'; session: string; title: string }
  | { type: 'dictation_started'; id: string; provider: string }
  | { type: 'dictation_stopped'; id: string }
  | { type: 'device_lost'; session: string; channel: string; message: string }
  | { type: 'save_failed'; session: string; unsaved: number }
  | ({ type: 'transcription_stopped'; session: string } & TranscriptionStopped)
  | { type: 'retranscribe_started'; session: string; stt_provider: string; total_ms: number }
  | { type: 'retranscribe_progress'; session: string; done_ms: number; total_ms: number }
  | {
      type: 'retranscribe_finished';
      session: string;
      outcome: 'replaced' | 'stopped' | 'failed';
      message: string | null;
      lines: number;
    }
  | { type: 'error'; session: string; message: string }
  | { type: 'lag'; dropped_partials: number };

/**
 * A meeting's transcription stopped by itself, say on a refused key. Sent as
 * an event, and kept in the session's meta as `transcription_stopped`.
 */
export interface TranscriptionStopped {
  /** Every channel stopped so far: 'mic', 'loopback', or both. */
  channels: string[];
  message: string;
  /** Session time of the first channel's stop. */
  at_ms: number;
  /** The recording carries on as audio until it is stopped. */
  audio_kept: boolean;
}

/** A capture device that went away, kept in the session's meta as `device_lost.{channel}`. */
export interface DeviceLost {
  /** Session time it was noticed. */
  at_ms: number;
  message: string;
}

export interface Health {
  status: string;
  version: string;
  state: 'idle' | 'recording' | 'stopping';
  active_session: string | null;
  /** A dictation has the mic, whoever started it. `state` says idle meanwhile. */
  dictating: boolean;
  /** The saved meeting being transcribed again, while one is. */
  retranscribing: { session: string; done_ms: number; total_ms: number } | null;
  /** Lines not saved yet, by session. Left out by an engine that doesn't report them here. */
  unsaved?: Record<string, number>;
}

export interface DeviceInfo {
  name: string;
  kind: 'input' | 'loopback';
  is_default: boolean;
  sample_rate_hz: number;
  channels: number;
  sample_format: string;
}

export interface ProviderInfo {
  id: string;
  kind: string;
  ready: boolean;
  detail: string;
  default: boolean;
}

export interface SegmentInfo {
  channel: number;
  speaker: string;
  t_start_ms: number;
  t_end_ms: number;
  text: string;
  provider: string;
}

export interface SessionSummary {
  id: string;
  title: string;
  started_at: number;
  ended_at: number | null;
  stt_provider: string;
  meta: Record<string, unknown>;
}

/** One page of the session list; `total` counts every session. */
export interface SessionPage {
  sessions: SessionSummary[];
  total: number;
}

export interface SummaryInfo {
  id: number;
  template: string;
  model: string;
  content: string;
  created_at: number;
}

/** One line of a transcript that a search found. */
export interface SearchMatch {
  session_id: string;
  session_title: string;
  /** Unix seconds. */
  started_at: number;
  /** The same channel number as SegmentInfo: 0 is the microphone. */
  channel: number;
  speaker: string;
  t_start_ms: number;
  t_end_ms: number;
  text: string;
}

/** One page of matches, most recent meeting first; `total` counts them all. */
export interface SearchPage {
  matches: SearchMatch[];
  total: number;
}

/** A copilot question kept by `copilot.retain_context`. */
export interface AskInfo {
  id: number;
  session_id: string | null;
  question: string;
  /** JSON of what was on screen, or null when the ask took no screen text. */
  screen_context: string | null;
  answer: string;
  provider: string;
  created_at: number;
}

export interface SessionDetail extends SessionSummary {
  transcript: SegmentInfo[];
  summaries: SummaryInfo[];
}

export interface LlmProviderInfo {
  id: string;
  model: string;
  ready: boolean;
  detail: string;
  default: boolean;
  /** Ollama only, while it has the model loaded: the share in GPU memory. */
  gpu_percent?: number | null;
}

/** GET /api/v1/llm/chatgpt: the ChatGPT sign-in, and one in progress. */
export interface ChatGptStatus {
  signed_in: boolean;
  email: string | null;
  model: string;
  signing_in: boolean;
  /** While signing in: the page the browser was sent to. */
  sign_in_url: string | null;
  /** How the last sign-in failed, until the next one starts. */
  error: string | null;
  manage_usage_url: string;
}

export interface TemplateInfo {
  name: string;
  overridden: boolean;
}

export interface ProvidersResponse {
  providers: ProviderInfo[];
  llm: LlmProviderInfo[];
  templates: TemplateInfo[];
}

export type Settings = Record<string, unknown>;

export interface CrashRecord {
  ts: number;
  version: string;
  os: string;
  arch: string;
  thread: string;
  message: string;
  location: string;
  backtrace: string;
}

export interface DiagnosticsInfo {
  system: { version: string; os: string; arch: string };
  crashes: CrashRecord[];
}

export interface EgressEntry {
  id: number;
  ts: number;
  session_id: string | null;
  /**
   * 'cloud' = Auricle sent it off the machine; 'local' = stayed on-device;
   * 'agent' = an MCP client read it, and where that client sent it next is
   * outside Auricle's view.
   */
  destination: 'cloud' | 'local' | 'agent';
  /** Provider name, or for 'agent' rows the MCP client's self-reported name. */
  provider: string;
  host: string | null;
  /** 'audio' | 'prompt' | 'summary' | 'title' | one of the MCP read kinds */
  kind: string;
  /** Rough size (chars for text; null for audio). */
  items: number | null;
  detail: string | null;
}

/** One (destination, counterparty) tally over the whole ledger. */
export interface EgressTotal {
  destination: 'cloud' | 'local' | 'agent';
  /** The cloud host, or the provider / agent client name when there is none. */
  who: string;
  count: number;
}

/**
 * `entries` is one page of the ledger; `totals` counts all of it. Headline
 * claims read from `totals` so they never depend on the page size.
 */
export interface EgressLedger {
  entries: EgressEntry[];
  totals: EgressTotal[];
}
