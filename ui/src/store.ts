import { create } from 'zustand';
import type {
  DeviceLost,
  Health,
  SegmentInfo,
  SessionDetail,
  TranscriptionStopped,
  WsEvent,
} from './types';
import {
  deviceLostLine,
  retranscribedLine,
  transcriptionStoppedLine,
  unsavedLine,
  type Retranscribed,
} from './words';

// Normalized transcript state, two layers:
//
//   rows/order   — one entry per STT segment (the unit partials update)
//   turns/turnOrder — consecutive same-channel segments grouped into
//                     speaker turns (the unit the document layout renders),
//                     cut at long pauses and at a length limit
//
// The single-row re-render property from Phase 5 survives grouping because
// a partial's text growth mutates ONLY rows[id]; the turn that contains it
// (and turnOrder) keep their object identity, so the virtualized turn
// shells never re-render on partial updates — just the one segment span.

export interface Row {
  id: string;
  channel: string;
  speaker: string;
  tStartMs: number;
  tEndMs: number;
  text: string;
  final: boolean;
}

export interface Turn {
  id: string;
  channel: string;
  speaker: string;
  tStartMs: number;
  segIds: string[];
}

export type ConnState = 'connecting' | 'open' | 'reconnecting';

export interface ModelDownload {
  doneMb: number;
  sizeMb: number;
}

interface AuricleState {
  conn: ConnState;
  engineState: 'idle' | 'recording' | 'stopping';
  activeSession: string | null;
  sessionTitle: string | null;
  sessionProvider: string | null;
  liveStartedAtMs: number | null;
  /** A dictation has the mic, whoever started it. The engine is idle meanwhile. */
  dictating: boolean;

  order: string[];
  rows: Record<string, Row>;
  partialRowByChannel: Record<string, string | undefined>;
  turnOrder: string[];
  turns: Record<string, Turn>;

  vu: Record<string, number>;
  latencyMs: number | null;
  /** The live meeting's lost devices, by channel. */
  deviceLost: Record<string, DeviceLost>;
  lastError: string | null;
  /** The live meeting's transcription stopped by itself. */
  transcriptionStopped: TranscriptionStopped | null;
  /**
   * Lines the engine has not managed to save, by session. A new meeting doesn't
   * clear it: they are missing from the one before until the engine says 0.
   */
  unsaved: Record<string, number>;
  /** Transient status line, e.g. a first-run model download blocking start. */
  notice: string | null;
  /**
   * How far that download has got. Apart from `notice` on purpose: screen
   * readers hear the notice, and a number changing every second would talk
   * over the meeting.
   */
  download: ModelDownload | null;
  /**
   * Whose start that download holds up: a meeting's, or a dictation's. A
   * dictation gets no session event to clear it, only its own stop.
   */
  downloadFor: string | null;
  /**
   * A start held up by that download was called off. The download itself runs
   * on, so the notice stays until the engine lets go of the session.
   */
  startCancelled: boolean;
  /** A saved meeting being transcribed again, and how much of its audio is read. */
  retranscribing: { session: string; doneMs: number; totalMs: number } | null;
  /** How the last such run ended, until another starts. */
  retranscribed: Retranscribed | null;
  droppedPartials: number;
  /** Bumped whenever the session list may have changed (start/stop/retitle). */
  sessionsVersion: number;
  /** Bumped after a settings or API-key change; the sidebar outlives that view. */
  settingsVersion: number;
  /**
   * Summary picks live here because SessionView remounts per session: a local
   * LLM chosen for one session must not fall back to the default on the next.
   * Null means no pick, so the default provider applies.
   */
  summaryTemplate: string;
  summaryProvider: string | null;
  /** Why the token prompt is open: no token yet, or one the daemon refused. */
  tokenPrompt: 'required' | 'rejected' | null;

  setConn: (c: ConnState) => void;
  applyEvent: (ev: WsEvent) => void;
  /** The stop was accepted. A no-op once session_stopped has beaten the response. */
  markStopping: (session: string) => void;
  /** Rebuild the transcript from persisted finals (reconnect resync). */
  loadFinals: (segments: SegmentInfo[]) => void;
  /** Hold socket events back until endResync, so a snapshot can't overwrite them. */
  beginResync: () => void;
  /** Apply a REST snapshot (null if the fetch failed), then replay held events. */
  endResync: (snapshot: { health: Health; detail: SessionDetail | null } | null) => void;
  resetLive: () => void;
  settingsChanged: () => void;
}

const finalRowId = (channel: string, tStartMs: number) => `f-${channel}-${tStartMs}`;
const channelName = (code: number) => (code === 0 ? 'mic' : 'loopback');

// Events held back while a resync is in flight, or null when none is. Not
// state: nothing renders it.
let resyncBuffer: WsEvent[] | null = null;

let turnCounter = 0;
const nextTurnId = () => `t${++turnCounter}`;

/** A pause this long ends a turn even when nobody else speaks. */
export const TURN_GAP_MS = 5_000;
/**
 * A turn takes no new segment this long after it began. Without a limit a
 * one-sided session (a two-hour webinar) is one DOM item with one timestamp
 * and one block on the session map.
 */
export const TURN_MAX_MS = 60_000;

/**
 * Whether `row` extends `turn`, whose latest row is `prev`. Reads only the
 * start of `row`, so a live row is placed correctly from its first partial,
 * and live and stored grouping agree.
 */
function continuesTurn(turn: Turn, prev: Row | undefined, row: Row): boolean {
  return (
    turn.channel === row.channel &&
    (!prev || row.tStartMs - prev.tEndMs < TURN_GAP_MS) &&
    row.tStartMs - turn.tStartMs < TURN_MAX_MS
  );
}

/** Pure grouping used by the stored-session view (and loadFinals). */
export function buildTurns(
  order: string[],
  rows: Record<string, Row>,
): { turnOrder: string[]; turns: Record<string, Turn> } {
  const turnOrder: string[] = [];
  const turns: Record<string, Turn> = {};
  let current: Turn | null = null;
  let prev: Row | undefined;
  for (const id of order) {
    const row = rows[id];
    if (!row) continue;
    if (current && continuesTurn(current, prev, row)) {
      current.segIds.push(id);
    } else {
      current = {
        id: `t-${turnOrder.length}`,
        channel: row.channel,
        speaker: row.speaker,
        tStartMs: row.tStartMs,
        segIds: [id],
      };
      turnOrder.push(current.id);
      turns[current.id] = current;
    }
    prev = row;
  }
  return { turnOrder, turns };
}

/** Append a new row id to the turn layers (mutating copies, not state). */
function appendToTurns(
  state: Pick<AuricleState, 'turnOrder' | 'turns' | 'rows'>,
  row: Row,
): Pick<AuricleState, 'turnOrder' | 'turns'> {
  const lastTurnId = state.turnOrder[state.turnOrder.length - 1];
  const lastTurn = lastTurnId ? state.turns[lastTurnId] : undefined;
  const prev = lastTurn && state.rows[lastTurn.segIds[lastTurn.segIds.length - 1]];
  if (lastTurn && continuesTurn(lastTurn, prev, row)) {
    return {
      turnOrder: state.turnOrder,
      turns: {
        ...state.turns,
        [lastTurn.id]: { ...lastTurn, segIds: [...lastTurn.segIds, row.id] },
      },
    };
  }
  const turn: Turn = {
    id: nextTurnId(),
    channel: row.channel,
    speaker: row.speaker,
    tStartMs: row.tStartMs,
    segIds: [row.id],
  };
  return {
    turnOrder: [...state.turnOrder, turn.id],
    turns: { ...state.turns, [turn.id]: turn },
  };
}

/**
 * The screen-reader status line: recording state and problems only. Transcript
 * text stays out, or a reader would talk over the meeting word by word. The
 * initial value is never spoken, only changes are, so "Not recording." is
 * heard once a session ends rather than at page load.
 */
export function liveStatus(s: AuricleState): string {
  const engine = {
    idle: 'Not recording.',
    recording: 'Recording.',
    stopping: 'Stopping recording.',
  }[s.engineState];
  return [
    s.conn === 'reconnecting' && 'Connection lost, reconnecting.',
    engine,
    s.dictating && 'Dictation is using your microphone.',
    s.notice,
    // No figure here or for the unsaved lines: one that keeps changing would
    // talk over everything else.
    s.retranscribing && 'Transcribing a saved meeting again.',
    s.retranscribed && retranscribedLine(s.retranscribed),
    s.activeSession && Object.keys(s.deviceLost).length > 0 && deviceLostLine(s.deviceLost),
    s.activeSession && s.transcriptionStopped && transcriptionStoppedLine(s.transcriptionStopped),
    s.activeSession && s.unsaved[s.activeSession] > 0 && unsavedLine(),
    s.activeSession && s.lastError && `Error: ${s.lastError}.`,
  ]
    .filter(Boolean)
    .join(' ');
}

/**
 * Changes when a meeting's stored form may have, whatever else is being
 * recorded, and whoever has it open then rereads it. Null for the live
 * meeting, whose page reads the socket.
 */
export const storedVersion = (s: AuricleState, session: string): number | null =>
  s.activeSession === session ? null : s.sessionsVersion;

export const useAuricle = create<AuricleState>((set, get) => ({
  conn: 'connecting',
  engineState: 'idle',
  activeSession: null,
  sessionTitle: null,
  sessionProvider: null,
  liveStartedAtMs: null,
  dictating: false,
  order: [],
  rows: {},
  partialRowByChannel: {},
  turnOrder: [],
  turns: {},
  vu: {},
  latencyMs: null,
  deviceLost: {},
  lastError: null,
  transcriptionStopped: null,
  unsaved: {},
  notice: null,
  download: null,
  downloadFor: null,
  startCancelled: false,
  retranscribing: null,
  retranscribed: null,
  droppedPartials: 0,
  sessionsVersion: 0,
  settingsVersion: 0,
  summaryTemplate: 'minutes',
  summaryProvider: null,
  tokenPrompt: null,

  setConn: (conn) => set({ conn }),

  applyEvent: (ev) => {
    if (resyncBuffer) {
      resyncBuffer.push(ev);
      return;
    }
    switch (ev.type) {
      case 'partial': {
        const { rows, partialRowByChannel, order, turnOrder, turns } = get();
        const existing = partialRowByChannel[ev.channel];
        if (existing && rows[existing] && !rows[existing].final) {
          // In-place growth: rows only. Turn identity untouched — this is
          // the single-row re-render path.
          set({
            rows: {
              ...rows,
              [existing]: { ...rows[existing], text: ev.text, tEndMs: ev.t_end_ms },
            },
          });
        } else {
          const row: Row = {
            id: `p-${ev.channel}-${ev.t_start_ms}-${order.length}`,
            channel: ev.channel,
            speaker: ev.speaker,
            tStartMs: ev.t_start_ms,
            tEndMs: ev.t_end_ms,
            text: ev.text,
            final: false,
          };
          set({
            rows: { ...rows, [row.id]: row },
            order: [...order, row.id],
            partialRowByChannel: { ...partialRowByChannel, [ev.channel]: row.id },
            ...appendToTurns({ turnOrder, turns, rows }, row),
          });
        }
        break;
      }
      case 'final': {
        const { rows, partialRowByChannel, order, turnOrder, turns } = get();
        const partialId = partialRowByChannel[ev.channel];
        const row: Row = {
          id: partialId ?? finalRowId(ev.channel, ev.t_start_ms),
          channel: ev.channel,
          speaker: ev.speaker,
          tStartMs: ev.t_start_ms,
          tEndMs: ev.t_end_ms,
          text: ev.text,
          final: true,
        };
        const isNewRow = !rows[row.id];
        set({
          rows: { ...rows, [row.id]: row },
          order: isNewRow ? [...order, row.id] : order,
          partialRowByChannel: { ...partialRowByChannel, [ev.channel]: undefined },
          latencyMs: ev.latency_ms ?? get().latencyMs,
          // A flipped partial already sits in its turn; only new rows join.
          ...(isNewRow ? appendToTurns({ turnOrder, turns, rows }, row) : {}),
        });
        break;
      }
      case 'partial_cleared': {
        // The engine dropped this line's final as speaker bleed, so no final
        // is coming to flip the row. Rare, so a full turn rebuild is fine.
        const { rows, order, partialRowByChannel } = get();
        const id = partialRowByChannel[ev.channel];
        if (!id) break;
        const kept = { ...rows };
        delete kept[id];
        const keptOrder = order.filter((rowId) => rowId !== id);
        set({
          rows: kept,
          order: keptOrder,
          partialRowByChannel: { ...partialRowByChannel, [ev.channel]: undefined },
          ...buildTurns(keptOrder, kept),
        });
        break;
      }
      case 'vu':
        set({ vu: { ...get().vu, [ev.channel]: ev.rms } });
        break;
      case 'model_download_started':
        // The start request is blocked on a first-run model download;
        // without this the Start button is a silent multi-minute hang.
        set({
          notice: `Downloading the ${ev.model} speech model, ${ev.size_mb} MB.`,
          download: { doneMb: 0, sizeMb: ev.size_mb },
          downloadFor: ev.session,
        });
        break;
      case 'model_download_progress':
        set({
          download: { doneMb: ev.done_mb, sizeMb: ev.size_mb },
          downloadFor: ev.session,
          // Heard once, when the step changes. A client that joined mid-way
          // never saw the start, so this may be its first word of it.
          notice:
            ev.done_mb >= ev.size_mb
              ? `Checking the ${ev.model} speech model.`
              : (get().notice ?? `Downloading the ${ev.model} speech model, ${ev.size_mb} MB.`),
        });
        break;
      case 'session_started':
        get().resetLive();
        set({
          engineState: 'recording',
          activeSession: ev.session,
          sessionTitle: ev.title,
          sessionProvider: ev.stt_provider,
          liveStartedAtMs: Date.now(),
          sessionsVersion: get().sessionsVersion + 1,
        });
        break;
      case 'session_stopped':
        set({
          engineState: 'idle',
          activeSession: null,
          vu: {},
          partialRowByChannel: {},
          notice: null,
          download: null,
          sessionsVersion: get().sessionsVersion + 1,
        });
        break;
      case 'dictation_started':
      case 'dictation_stopped':
        set({ dictating: ev.type === 'dictation_started' });
        // A first dictation downloads the model as a first meeting would,
        // but the session events that clear the notice never come for it.
        if (get().downloadFor === ev.id) {
          set({ notice: null, download: null, downloadFor: null });
        }
        break;
      case 'retranscribe_started':
        set({
          retranscribing: { session: ev.session, doneMs: 0, totalMs: ev.total_ms },
          retranscribed: null,
          // A model it had to download first is in.
          ...(get().downloadFor === ev.session
            ? { notice: null, download: null, downloadFor: null }
            : {}),
        });
        break;
      case 'retranscribe_progress':
        if (get().retranscribing?.session === ev.session) {
          set({
            retranscribing: { session: ev.session, doneMs: ev.done_ms, totalMs: ev.total_ms },
          });
        }
        break;
      case 'retranscribe_finished':
        set({
          retranscribing: null,
          // A run that never got going told its caller why, and nobody else
          // knew of it.
          ...(get().retranscribing?.session === ev.session
            ? {
                retranscribed: {
                  session: ev.session,
                  outcome: ev.outcome,
                  message: ev.message,
                  lines: ev.lines,
                },
              }
            : {}),
          ...(get().downloadFor === ev.session
            ? { notice: null, download: null, downloadFor: null }
            : {}),
          // A replaced transcript is reread by whoever has the meeting open.
          sessionsVersion: get().sessionsVersion + 1,
        });
        break;
      case 'session_updated':
        // Currently: the post-stop auto-title landed.
        set({ sessionsVersion: get().sessionsVersion + 1 });
        break;
      case 'device_lost': {
        // The event carries no time, so this is when we heard of it.
        const { deviceLost, liveStartedAtMs } = get();
        const at_ms = liveStartedAtMs === null ? 0 : Math.max(0, Date.now() - liveStartedAtMs);
        set({ deviceLost: { ...deviceLost, [ev.channel]: { at_ms, message: ev.message } } });
        break;
      }
      case 'save_failed':
        set({
          unsaved: { ...get().unsaved, [ev.session]: ev.unsaved },
          // Saved after all once the meeting was over: whoever has it open
          // rereads it. The live meeting's page has every line already.
          sessionsVersion:
            get().sessionsVersion +
            (ev.unsaved === 0 && ev.session !== get().activeSession ? 1 : 0),
        });
        break;
      case 'transcription_stopped':
        set({
          transcriptionStopped: {
            channels: ev.channels,
            message: ev.message,
            at_ms: ev.at_ms,
            audio_kept: ev.audio_kept,
          },
        });
        break;
      case 'error':
        set({ lastError: ev.message });
        break;
      case 'lag':
        set({ droppedPartials: ev.dropped_partials });
        break;
    }
  },

  markStopping: (session) => {
    if (get().activeSession === session) set({ engineState: 'stopping' });
  },

  loadFinals: (segments) => {
    const rows: Record<string, Row> = {};
    const order: string[] = [];
    for (const seg of segments) {
      const channel = channelName(seg.channel);
      const id = finalRowId(channel, seg.t_start_ms);
      if (!rows[id]) order.push(id);
      rows[id] = {
        id,
        channel,
        speaker: seg.speaker,
        tStartMs: seg.t_start_ms,
        tEndMs: seg.t_end_ms,
        text: seg.text,
        final: true,
      };
    }
    set({ rows, order, partialRowByChannel: {}, ...buildTurns(order, rows) });
  },

  beginResync: () => {
    resyncBuffer = [];
  },

  endResync: (snapshot) => {
    const held = resyncBuffer ?? [];
    resyncBuffer = null;
    if (snapshot) {
      const { health, detail } = snapshot;
      // Another session started while we were away: its banners aren't ours.
      if (detail && detail.id !== get().activeSession) get().resetLive();
      set({
        engineState: health.state,
        activeSession: health.active_session,
        dictating: health.dictating,
        retranscribing: health.retranscribing && {
          session: health.retranscribing.session,
          doneMs: health.retranscribing.done_ms,
          totalMs: health.retranscribing.total_ms,
        },
        // Told only when it changes, so a count missed meanwhile would stay.
        unsaved: health.unsaved ?? get().unsaved,
        sessionsVersion: get().sessionsVersion + 1,
      });
      if (detail) {
        set({
          sessionTitle: detail.title,
          sessionProvider: detail.stt_provider,
          liveStartedAtMs: detail.started_at * 1000,
          // A meeting going on as audio only says so after a reload too.
          transcriptionStopped:
            (detail.meta['transcription_stopped'] as TranscriptionStopped | undefined) ?? null,
          deviceLost: {
            ...get().deviceLost,
            ...(detail.meta['device_lost'] as Record<string, DeviceLost> | undefined),
          },
        });
        get().loadFinals(detail.transcript);
      }
    }
    // Held partials are dropped: one could reopen a segment the snapshot
    // already has as final, and the next partial carries the text anyway.
    for (const ev of held) {
      if (ev.type !== 'partial') get().applyEvent(ev);
    }
  },

  resetLive: () =>
    set({
      order: [],
      rows: {},
      partialRowByChannel: {},
      turnOrder: [],
      turns: {},
      vu: {},
      latencyMs: null,
      deviceLost: {},
      lastError: null,
      transcriptionStopped: null,
      notice: null,
      download: null,
      droppedPartials: 0,
      liveStartedAtMs: null,
    }),

  settingsChanged: () =>
    set({ settingsVersion: get().settingsVersion + 1, summaryProvider: null }),
}));
