import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { SoundCheckResult } from './components/SoundCheck';
import { applyFrame, readFrames, takeFrames, type SoundCheckFrame } from './soundcheck';

const opened: SoundCheckFrame = {
  type: 'opened',
  mic: { device: 'Microphone (Headset)' },
  loopback: { device: 'Speakers' },
};
const levels = (mic: number | null, loopback: number | null): SoundCheckFrame => ({
  type: 'levels',
  mic,
  loopback,
});
const after = (...frames: SoundCheckFrame[]) =>
  frames.reduce<ReturnType<typeof applyFrame>>(applyFrame, null);

describe('takeFrames', () => {
  it('keeps a frame that is still arriving for the next read', () => {
    const first = takeFrames('data: {"type":"levels","mic":0.5,"loopback":0}\n\ndata: {"ty');
    expect(first.frames).toEqual([levels(0.5, 0)]);
    const second = takeFrames(`${first.rest}pe":"levels","mic":null,"loopback":0.2}\n\n`);
    expect(second).toEqual({ frames: [levels(null, 0.2)], rest: '' });
  });

  it('passes over anything that is not data', () => {
    expect(takeFrames(': keep-alive\n\n').frames).toEqual([]);
  });
});

describe('readFrames', () => {
  it('reads frames however the stream is cut up', async () => {
    const text = `data: ${JSON.stringify(opened)}\n\ndata: ${JSON.stringify(levels(0.2, 0))}\n\n`;
    const bytes = new TextEncoder().encode(text);
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        for (let at = 0; at < bytes.length; at += 7) controller.enqueue(bytes.slice(at, at + 7));
        controller.close();
      },
    });
    const frames: SoundCheckFrame[] = [];
    await readFrames(body, (frame) => frames.push(frame));
    expect(frames).toEqual([opened, levels(0.2, 0)]);
  });
});

describe('applyFrame', () => {
  it('stays heard once something loud enough has arrived', () => {
    const sides = after(opened, levels(0.2, 0), levels(0.001, 0));
    expect(sides?.mic).toEqual({ error: null, rms: 0.001, heard: true });
    expect(sides?.loopback).toEqual({ error: null, rms: 0, heard: false });
  });

  it('does not take the hiss of an idle microphone for a voice', () => {
    expect(after(opened, levels(0.003, 0))?.mic.heard).toBe(false);
  });

  it('keeps why a device did not open', () => {
    const sides = after(
      { ...opened, mic: { error: 'no input device named "Headset"' } },
      levels(null, 0.3),
    );
    expect(sides?.mic).toEqual({
      error: 'no input device named "Headset"',
      rms: 0,
      heard: false,
    });
    expect(sides?.loopback.heard).toBe(true);
  });

  it('starts again with each check', () => {
    expect(after(opened, levels(0.2, 0.2), opened)?.mic.heard).toBe(false);
  });
});

describe('SoundCheckResult', () => {
  const html = (frames: SoundCheckFrame[], running: boolean) =>
    renderToStaticMarkup(createElement(SoundCheckResult, { sides: after(...frames)!, running }));

  it('asks for sound, then says what it heard', () => {
    const asking = html([opened], true);
    expect(asking).toContain('Say something.');
    expect(asking).toContain('Play a video or some music.');

    const heard = html([opened, levels(0.2, 0.2)], true);
    expect(heard).toContain('Heard you.');
    expect(heard).toContain('Heard your computer.');
  });

  it('says so when a check ends having heard nothing', () => {
    const ended = html([opened, levels(0, 0)], false);
    expect(ended).toContain('pick another microphone');
    expect(ended).toContain('Play something and check again.');
  });

  it('says why a device did not open in place of its meter', () => {
    const failed = html([{ ...opened, mic: { error: 'no input device named "Headset"' } }], true);
    expect(failed).toContain('Couldn’t open it: no input device named &quot;Headset&quot;');
    expect(failed.match(/vu-track/g)).toHaveLength(1);
  });
});
