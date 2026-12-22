// How the interface says things. The API's ids stay in the API.

import type { DeviceLost, TranscriptionStopped } from './types';

const PROVIDER_NAMES: Record<string, string> = {
  'whisper-local': 'Whisper',
  deepgram: 'Deepgram',
  'groq-whisper': 'Groq Whisper',
  groq: 'Groq',
  'openai-compat': 'OpenAI-compatible',
  ollama: 'Ollama',
  chatgpt: 'ChatGPT',
};

/**
 * What a meeting whose transcription stopped by itself says about it. `at` is
 * the session time it stopped, for a meeting that is over; without it, the
 * stop is happening now.
 */
export function transcriptionStoppedLine(t: TranscriptionStopped, at?: string): string {
  const both = t.channels.length > 1;
  const which = both
    ? 'Transcription'
    : t.channels[0] === 'mic'
      ? 'Transcription of your microphone'
      : 'Transcription of system audio';
  const why = t.message.replace(/\.?$/, '.');
  if (at === undefined) {
    return t.audio_kept
      ? `${which} stopped: ${why} The audio is still being recorded until you stop.`
      : `${which} stopped: ${why}`;
  }
  const after = t.audio_kept
    ? ' The audio was kept to the end.'
    : both
      ? ' Nothing after that was transcribed.'
      : '';
  return `${which} stopped at ${at}: ${why}${after}`;
}

const sentence = (text: string): string => text.replace(/\.?$/, '.');

/** What a running meeting says about the devices it has lost, by channel. */
export function deviceLostLine(lost: Record<string, DeviceLost>): string {
  const why = Object.entries(lost)
    .map(([channel, d]) => sentence(channel === 'mic' ? d.message : `System audio: ${d.message}`))
    .join(' ');
  return Object.keys(lost).length > 1
    ? `Both audio devices lost: ${why} Auricle may be recording nothing now. Reconnect them, ` +
        'then stop and start a new recording.'
    : `Audio device lost: ${why} Reconnect it, then stop and start a new recording to capture ` +
        'that side again.';
}

/** The same for a meeting that is over. `at` writes a session time. */
export function savedDeviceLostLine(
  lost: Record<string, DeviceLost>,
  at: (ms: number) => string,
): string {
  return Object.entries(lost)
    .map(([channel, d]) => {
      const [device, side] =
        channel === 'mic' ? ['The microphone', 'Your side'] : ['System audio', 'Their side'];
      return (
        `${device} was lost at ${at(d.at_ms)}: ${sentence(d.message)} ` +
        `${side} may be missing from there on.`
      );
    })
    .join(' ');
}

/**
 * What a saved meeting says when its `meta.dropped` counts audio or lines that
 * never reached the transcript, or null when nothing did. `stt_chunks` alone is
 * only live previews skipped, and `bleed_finals` are repeats left out on purpose.
 */
export function wordsMissingLine(dropped: unknown): string | null {
  const channels = (dropped ?? {}) as Record<string, Record<string, number> | undefined>;
  const lost = (channel: string): boolean =>
    Object.entries(channels[channel] ?? {}).some(([what, n]) => what !== 'stt_chunks' && n > 0);
  const [mic, loopback] = [lost('mic'), lost('loopback')];
  if (!mic && !loopback) return null;
  const side = mic && loopback ? 'both sides' : mic ? 'your side' : 'their side';
  return (
    `Some words may be missing from ${side} of this transcript: part of the audio was lost or ` +
    'could not be transcribed.'
  );
}

/**
 * What a meeting says about lines the engine could not write to its database.
 * Without `count` it stays the same however many there are.
 */
export function unsavedLine(count?: number): string {
  return (
    `${count === 1 ? '1 line of this transcript is' : `${count ?? 'Some'} lines of this transcript are`} ` +
    'not saved. The disk may be full: free up some space, because unsaved lines are lost when ' +
    'Auricle closes.'
  );
}

/** How a run to transcribe a saved meeting again ended. */
export interface Retranscribed {
  session: string;
  outcome: 'replaced' | 'stopped' | 'failed';
  message: string | null;
  lines: number;
}

/** What a meeting says once a run to transcribe it again is over. */
export function retranscribedLine(r: Retranscribed): string {
  if (r.outcome === 'replaced') {
    const lines = r.lines === 1 ? '1 line' : `${r.lines} lines`;
    return `Transcribed again. The new transcript, ${lines}, replaced the old one.`;
  }
  const kept = 'The transcript is as it was.';
  if (r.outcome === 'stopped') {
    return r.message
      ? `Transcribing again stopped because ${r.message}. ${kept}`
      : `Transcribing again was stopped. ${kept}`;
  }
  const why = (r.message ?? 'it stopped unexpectedly').replace(/\.?$/, '.');
  return `The new transcript was not finished: ${why} ${kept}`;
}

/**
 * Why the graphics card is off, from the engine's `gpu_turned_off` setting:
 * it turns the card off itself when the engine before it died transcribing on
 * one. Null when it didn't.
 */
export function gpuTurnedOffNote(turnedOff: unknown): string | null {
  const t = turnedOff as { at?: unknown; gpu?: unknown } | null | undefined;
  if (typeof t?.at !== 'number' || typeof t.gpu !== 'string') return null;
  const day = new Date(t.at * 1000).toLocaleDateString(undefined, {
    month: 'short',
    day: 'numeric',
  });
  return (
    `Turned off on ${day}: Auricle stopped while transcribing on ${t.gpu}, most likely a ` +
    'graphics driver fault, so it now uses the processor. Turn it back on to try the card again.'
  );
}

/** A provider as a person would name it. An id we don't know is shown as it is. */
export const providerName = (id: string): string => PROVIDER_NAMES[id] ?? id;

/** A summary template's file name as a label: action-items reads "Action items". */
export function templateName(name: string): string {
  const words = name.replace(/[-_]/g, ' ');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/**
 * Which side of the line a provider's data ends up on, when we know the provider.
 * Ollama isn't here: it runs some models on this machine and others in its cloud.
 */
const PROVIDER_PLACES: Record<string, 'local' | 'cloud'> = {
  'whisper-local': 'local',
  deepgram: 'cloud',
  'groq-whisper': 'cloud',
  groq: 'cloud',
  'openai-compat': 'cloud',
  chatgpt: 'cloud',
};

export const providerPlace = (id: string): 'local' | 'cloud' | undefined => PROVIDER_PLACES[id];

/** A provider and where it runs, for anything recording who handled a meeting. */
export function providerWhere(id: string): string {
  const place = providerPlace(id);
  const where = place === 'local' ? ', on this machine' : place === 'cloud' ? ', in the cloud' : '';
  return `${providerName(id)}${where}`;
}

/** Where a model download stands. Once every byte is in, the engine is verifying it. */
export function downloadLine(d: { doneMb: number; sizeMb: number }): string {
  return d.doneMb >= d.sizeMb
    ? 'Checking the speech model'
    : // No-break spaces: the figures read as one, and must not split across lines.
      `Downloading the speech model, ${Math.floor(d.doneMb)}\u00a0of\u00a0${d.sizeMb}\u00a0MB`;
}

/**
 * A summary without its opening heading, when that only repeats the meeting's
 * title or the template's name, both already on the page. A heading that says
 * something new stays.
 */
export function withoutRepeatedTitle(content: string, ...known: string[]): string {
  const start = content.trimStart();
  // The first line is cut off before matching. `\s` matches every line break
  // and `.` doesn't, so a pattern over the whole text can be made to backtrack
  // for minutes by a heading padded with spaces.
  const [line] = start.split(/\r\n|[\n\r\u2028\u2029]/, 1);
  const opening = /^#{1,2}\s+(\S.*)$/.exec(line.trimEnd());
  if (!opening) return content;
  const heading = opening[1].toLowerCase();
  const repeats = known.some((name) => {
    const lower = name.toLowerCase();
    return lower.includes(heading) || heading.includes(lower);
  });
  return repeats ? start.slice(line.length).trimStart() : content;
}

/** Calendar days since a moment, so 11 pm last night is yesterday even at 1 am. */
export function daysAgo(unixSecs: number, now = new Date()): number {
  const startOfDay = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  return Math.round((startOfDay(now) - startOfDay(new Date(unixSecs * 1000))) / 86_400_000);
}

/** When a meeting happened, in the same days the sidebar groups by. */
export function agoWord(unixSecs: number, now = new Date()): string {
  const days = daysAgo(unixSecs, now);
  if (days <= 0) return 'today';
  if (days === 1) return 'yesterday';
  return `${days} days ago`;
}

/** Where Ollama runs the model, from the share it holds in GPU memory, or
 *  nothing while it has the model unloaded. */
export function ollamaPlace(model: string, gpuPercent: number | null | undefined): string | null {
  if (gpuPercent == null) return null;
  if (gpuPercent >= 100) return `Ollama is running ${model} on your graphics card.`;
  if (gpuPercent <= 0) {
    return (
      `Ollama is running ${model} on the CPU only, so summaries and answers are slow. A ` +
      'graphics card, or a smaller model, would speed them up.'
    );
  }
  return (
    `Ollama is running ${model} ${gpuPercent}% on your graphics card and the rest on the CPU, ` +
    'which slows summaries and answers. A smaller model may fit on the card.'
  );
}
