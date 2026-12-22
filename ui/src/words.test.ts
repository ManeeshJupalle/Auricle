import { describe, expect, it } from 'vitest';
import { chatGptModel } from './components/ChatGptSignIn';
import { hasMatch, markParts } from './components/Marked';
import { canTranscribeSaved, pickLabel, savedPickLabel } from './components/Sidebar';
import { byMeeting } from './views/Search';
import type { ProviderInfo, SearchMatch } from './types';
import {
  agoWord,
  daysAgo,
  deviceLostLine,
  downloadLine,
  gpuTurnedOffNote,
  providerName,
  providerPlace,
  retranscribedLine,
  ollamaPlace,
  providerWhere,
  savedDeviceLostLine,
  templateName,
  transcriptionStoppedLine,
  unsavedLine,
  withoutRepeatedTitle,
  wordsMissingLine,
} from './words';

describe('gpuTurnedOffNote', () => {
  it('names the card and how to try it again', () => {
    const note = gpuTurnedOffNote({ at: 1_765_000_000, gpu: 'Radeon RX 7600' });
    expect(note).toMatch(/^Turned off on .+: Auricle stopped while transcribing on Radeon RX 7600,/);
    expect(note).toMatch(/Turn it back on to try the card again\.$/);
  });

  it('says nothing when the engine did not turn it off', () => {
    expect(gpuTurnedOffNote(undefined)).toBeNull();
    expect(gpuTurnedOffNote(null)).toBeNull();
    expect(gpuTurnedOffNote({ gpu: 'Radeon RX 7600' })).toBeNull();
  });
});

describe('transcriptionStoppedLine', () => {
  const refused = {
    channels: ['mic', 'loopback'],
    message: 'HTTP 401 from Groq; check the API key and model. Not retrying',
    at_ms: 192_000,
    audio_kept: false,
  };

  it('says why, now, and whether the audio goes on', () => {
    expect(transcriptionStoppedLine(refused)).toBe(
      'Transcription stopped: HTTP 401 from Groq; check the API key and model. Not retrying.',
    );
    expect(transcriptionStoppedLine({ ...refused, audio_kept: true })).toBe(
      'Transcription stopped: HTTP 401 from Groq; check the API key and model. Not retrying. ' +
        'The audio is still being recorded until you stop.',
    );
  });

  it('says when, once the meeting is over', () => {
    expect(transcriptionStoppedLine(refused, '03:12')).toBe(
      'Transcription stopped at 03:12: HTTP 401 from Groq; check the API key and model. ' +
        'Not retrying. Nothing after that was transcribed.',
    );
    expect(transcriptionStoppedLine({ ...refused, audio_kept: true }, '03:12')).toContain(
      'The audio was kept to the end.',
    );
  });

  it('names the one side that stopped, and claims nothing about the other', () => {
    const mic = { ...refused, channels: ['mic'], message: 'the worker is gone.' };
    expect(transcriptionStoppedLine(mic)).toBe(
      'Transcription of your microphone stopped: the worker is gone.',
    );
    expect(transcriptionStoppedLine({ ...mic, channels: ['loopback'] }, '01:00')).toBe(
      'Transcription of system audio stopped at 01:00: the worker is gone.',
    );
  });
});

describe('lost devices', () => {
  const mic = { at_ms: 602_000, message: 'the microphone was unplugged' };
  const loopback = { at_ms: 604_000, message: 'the output is gone.' };

  it('says which side is gone while the meeting runs', () => {
    expect(deviceLostLine({ mic })).toBe(
      'Audio device lost: the microphone was unplugged. Reconnect it, then stop and start a new ' +
        'recording to capture that side again.',
    );
    expect(deviceLostLine({ loopback })).toContain('lost: System audio: the output is gone. Rec');
  });

  it('says that nothing may be recorded once both are gone', () => {
    const line = deviceLostLine({ mic, loopback });
    expect(line).toMatch(/^Both audio devices lost: the microphone was unplugged\. System audio: /);
    expect(line).toContain('Auricle may be recording nothing now.');
  });

  it('says from when each side may be missing, once the meeting is over', () => {
    const at = (ms: number) => `${ms / 1000}s`;
    expect(savedDeviceLostLine({ mic, loopback }, at)).toBe(
      'The microphone was lost at 602s: the microphone was unplugged. Your side may be missing ' +
        'from there on. System audio was lost at 604s: the output is gone. Their side may be ' +
        'missing from there on.',
    );
  });
});

describe('wordsMissingLine', () => {
  const clean = { capture_ms: 0, stt_chunks: 0, stt_finals: 0 };

  it('says whose words may be missing', () => {
    expect(wordsMissingLine({ mic: { ...clean, stt_chunks: 2, stt_finals: 2 } })).toContain(
      'missing from your side',
    );
    expect(wordsMissingLine({ loopback: { ...clean, capture_ms: 250 } })).toContain(
      'missing from their side',
    );
    expect(
      wordsMissingLine({ mic: { ...clean, capture_ms: 1 }, loopback: { ...clean, stt_finals: 1 } }),
    ).toContain('missing from both sides');
  });

  it('says nothing when no words were lost', () => {
    expect(wordsMissingLine(undefined)).toBeNull();
    expect(wordsMissingLine({ mic: clean })).toBeNull();
    // Live previews skipped, and repeats left out: the transcript is whole.
    expect(wordsMissingLine({ mic: { ...clean, stt_chunks: 9 }, bleed_finals: 3 })).toBeNull();
  });
});

describe('unsavedLine', () => {
  it('counts the lines', () => {
    expect(unsavedLine(1)).toMatch(/^1 line of this transcript is not saved\./);
    expect(unsavedLine(3)).toMatch(/^3 lines of this transcript are not saved\./);
    expect(unsavedLine()).toMatch(/^Some lines of this transcript are not saved\./);
  });
});

describe('providerName', () => {
  it('names the providers people know', () => {
    expect(providerName('whisper-local')).toBe('Whisper');
    expect(providerName('openai-compat')).toBe('OpenAI-compatible');
    expect(providerName('chatgpt')).toBe('ChatGPT');
    expect(providerPlace('chatgpt')).toBe('cloud');
  });

  it('shows an id it does not know as it is', () => {
    expect(providerName('my-own-llm')).toBe('my-own-llm');
  });
});

describe('chatGptModel', () => {
  it('keeps the model in use, listed or not', () => {
    expect(chatGptModel('b', ['a', 'b'])).toBe('b');
    expect(chatGptModel('gone', ['a'])).toBe('gone');
  });

  it('falls back to the first model the plan lists, then to nothing', () => {
    expect(chatGptModel('', ['a', 'b'])).toBe('a');
    expect(chatGptModel('', [])).toBe('');
  });
});

describe('providerPlace', () => {
  it('knows which side of the line each provider is on', () => {
    expect(providerPlace('whisper-local')).toBe('local');
    expect(providerPlace('deepgram')).toBe('cloud');
  });

  it('makes no claim about Ollama, which has cloud models too', () => {
    expect(providerPlace('ollama')).toBeUndefined();
  });

  it('makes no claim about a provider it does not know', () => {
    expect(providerPlace('my-own-llm')).toBeUndefined();
    expect(providerWhere('my-own-llm')).toBe('my-own-llm');
  });

  it('says it in words too', () => {
    expect(providerWhere('deepgram')).toBe('Deepgram, in the cloud');
    expect(providerWhere('whisper-local')).toBe('Whisper, on this machine');
  });
});

describe('downloadLine', () => {
  it('counts what has arrived', () => {
    expect(downloadLine({ doneMb: 62.4, sizeMb: 142 }).replace(/\u00a0/g, ' ')).toBe(
      'Downloading the speech model, 62 of 142 MB',
    );
  });

  it('starts at zero, before the first progress event', () => {
    expect(downloadLine({ doneMb: 0, sizeMb: 142 }).replace(/\u00a0/g, ' ')).toContain(
      '0 of 142 MB',
    );
  });

  it('keeps the figures together when the line wraps', () => {
    expect(downloadLine({ doneMb: 62, sizeMb: 142 })).toContain('62\u00a0of\u00a0142\u00a0MB');
  });

  it('turns into checking once every byte is in', () => {
    expect(downloadLine({ doneMb: 142, sizeMb: 142 })).toBe('Checking the speech model');
  });
});

describe('withoutRepeatedTitle', () => {
  const title = 'Q3 retention review with the growth team';

  it('drops an opening heading the page already shows', () => {
    expect(withoutRepeatedTitle('# Q3 retention review\n\nDecided.', title)).toBe('Decided.');
    expect(withoutRepeatedTitle('## Action items\n- one', 'Action items')).toBe('- one');
  });

  it('keeps a heading that says something new', () => {
    const summary = '# Renewal risk at Northwind\n\nDecided.';
    expect(withoutRepeatedTitle(summary, title, 'Minutes')).toBe(summary);
  });

  it('leaves a summary with no heading alone', () => {
    expect(withoutRepeatedTitle('Decided.', title)).toBe('Decided.');
  });

  it('is not slowed down by a heading padded with spaces', () => {
    const pad = ' '.repeat(5000);
    const started = performance.now();
    for (const br of ['\u2028', '\r', '\n']) {
      const summary = `#${pad}x${pad}${br}y`;
      expect(withoutRepeatedTitle(summary, title)).toBe(summary);
    }
    expect(performance.now() - started).toBeLessThan(500);
  });
});

describe('templateName', () => {
  it('turns a file name into a label', () => {
    expect(templateName('minutes')).toBe('Minutes');
    expect(templateName('action-items')).toBe('Action items');
  });
});

describe('agoWord', () => {
  const at = (y: number, m: number, d: number, h: number) =>
    new Date(y, m, d, h).getTime() / 1000;
  const oneAm = new Date(2026, 10, 7, 1);

  it('counts calendar days, so last night is yesterday at 1 am', () => {
    expect(daysAgo(at(2026, 10, 6, 23), oneAm)).toBe(1);
    expect(agoWord(at(2026, 10, 6, 23), oneAm)).toBe('yesterday');
  });

  it('agrees with the sidebar about today and older days', () => {
    expect(agoWord(at(2026, 10, 7, 0), oneAm)).toBe('today');
    expect(agoWord(at(2026, 10, 3, 12), oneAm)).toBe('4 days ago');
  });
});

describe('markParts', () => {
  const marked = (text: string, q: string) =>
    markParts(text, q)
      .filter((p) => p.hit)
      .map((p) => p.text);

  it('finds every occurrence, whatever the case, and keeps the original case', () => {
    expect(marked('Northwind renews. NORTHWIND has left.', 'northwind')).toEqual([
      'Northwind',
      'NORTHWIND',
    ]);
  });

  it('matches the whole phrase literally, as the server does', () => {
    expect(marked('week six email', 'six email')).toEqual(['six email']);
    expect(marked('week email six', 'six email')).toEqual([]);
    expect(marked('a.b and axb', 'a.b')).toEqual(['a.b']);
  });

  it('gives back the text unchanged', () => {
    const text = 'The Northwind renewal is in six weeks';
    expect(
      markParts(text, 'northwind')
        .map((p) => p.text)
        .join(''),
    ).toBe(text);
  });

  it('marks nothing for an empty query', () => {
    expect(markParts('anything', '  ')).toEqual([{ text: 'anything', hit: false }]);
    expect(hasMatch('anything', '  ')).toBe(false);
  });
});

describe('byMeeting', () => {
  const match = (session_id: string, t_start_ms: number): SearchMatch => ({
    session_id,
    session_title: session_id,
    started_at: 0,
    channel: 1,
    speaker: 'Them',
    t_start_ms,
    t_end_ms: t_start_ms + 1,
    text: '',
  });

  it('keeps the order the server sent', () => {
    const groups = byMeeting([match('newer', 5), match('newer', 9), match('older', 1)]);

    expect(groups.map((g) => g[0].session_id)).toEqual(['newer', 'older']);
    expect(groups[0].map((m) => m.t_start_ms)).toEqual([5, 9]);
  });
});

describe('pickLabel', () => {
  const provider = (over: Partial<ProviderInfo>): ProviderInfo => ({
    id: 'whisper-local',
    kind: 'local',
    ready: true,
    detail: '',
    default: true,
    ...over,
  });

  it('says where the audio goes, so the choice is honest before Start', () => {
    expect(pickLabel(provider({}))).toBe('Whisper on this machine');
    expect(pickLabel(provider({ id: 'deepgram', kind: 'cloud-streaming' }))).toBe(
      'Deepgram in the cloud',
    );
  });

  it('says when it cannot run yet', () => {
    expect(pickLabel(provider({ ready: false }))).toBe('Whisper on this machine, downloads first');
    expect(pickLabel(provider({ id: 'openai-compat', kind: 'cloud-batch', ready: false }))).toBe(
      'OpenAI-compatible in the cloud, not ready',
    );
  });
});

describe('transcribing saved audio again', () => {
  const provider = (over: Partial<ProviderInfo>): ProviderInfo => ({
    id: 'whisper-local',
    kind: 'local',
    ready: true,
    detail: '',
    default: true,
    ...over,
  });
  const run = { session: 's3', lines: 0, message: null };

  it('offers every ready provider but one that only follows live speech', () => {
    expect(canTranscribeSaved(provider({}))).toBe(true);
    expect(canTranscribeSaved(provider({ ready: false }))).toBe(true);
    expect(canTranscribeSaved(provider({ id: 'groq-whisper', kind: 'cloud-batch' }))).toBe(true);
    expect(canTranscribeSaved(provider({ id: 'groq-whisper', kind: 'cloud-batch', ready: false }))).toBe(
      false,
    );
    const deepgram = provider({ id: 'deepgram', kind: 'cloud-streaming' });
    expect(canTranscribeSaved(deepgram)).toBe(false);
    expect(savedPickLabel(deepgram)).toBe('Deepgram, live speech only');
    expect(savedPickLabel(provider({ id: 'groq-whisper', kind: 'cloud-batch' }))).toBe(
      'Groq Whisper in the cloud',
    );
  });

  it('says the old transcript was replaced only when it was', () => {
    expect(retranscribedLine({ ...run, outcome: 'replaced', lines: 42 })).toBe(
      'Transcribed again. The new transcript, 42 lines, replaced the old one.',
    );
    expect(retranscribedLine({ ...run, outcome: 'replaced', lines: 1 })).toContain('1 line,');
  });

  it('says the transcript is as it was after a stop or a failure', () => {
    expect(retranscribedLine({ ...run, outcome: 'stopped' })).toBe(
      'Transcribing again was stopped. The transcript is as it was.',
    );
    expect(
      retranscribedLine({ ...run, outcome: 'stopped', message: 'a recording or a dictation started' }),
    ).toBe(
      'Transcribing again stopped because a recording or a dictation started. The transcript is as it was.',
    );
    expect(
      retranscribedLine({ ...run, outcome: 'failed', message: 'no speech was heard in the saved audio' }),
    ).toBe(
      'The new transcript was not finished: no speech was heard in the saved audio. The transcript is as it was.',
    );
  });
});

describe('ollamaPlace', () => {
  it('says nothing while the model is not loaded', () => {
    expect(ollamaPlace('llama3.1', null)).toBeNull();
    expect(ollamaPlace('llama3.1', undefined)).toBeNull();
  });

  it('says where the model runs, with a hint when the CPU has part of it', () => {
    expect(ollamaPlace('llama3.1', 100)).toBe('Ollama is running llama3.1 on your graphics card.');
    expect(ollamaPlace('llama3.1', 75)).toBe(
      'Ollama is running llama3.1 75% on your graphics card and the rest on the CPU, which ' +
        'slows summaries and answers. A smaller model may fit on the card.',
    );
    expect(ollamaPlace('llama3.1', 0)).toBe(
      'Ollama is running llama3.1 on the CPU only, so summaries and answers are slow. A ' +
        'graphics card, or a smaller model, would speed them up.',
    );
  });
});
