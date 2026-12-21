// How the interface says things. The API's ids stay in the API.

import type { TranscriptionStopped } from './types';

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

/** Which side of the line a provider's data ends up on, when we know the provider. */
const PROVIDER_PLACES: Record<string, 'local' | 'cloud'> = {
  'whisper-local': 'local',
  ollama: 'local',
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
  const opening = /^\s*#{1,2}\s+(.+?)\s*(?:\r?\n|$)/.exec(content);
  if (!opening) return content;
  const heading = opening[1].toLowerCase();
  const repeats = known.some((name) => {
    const lower = name.toLowerCase();
    return lower.includes(heading) || heading.includes(lower);
  });
  return repeats ? content.slice(opening[0].length) : content;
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
