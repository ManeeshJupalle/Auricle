/** One side of a sound check: the device that opened, or why none did. */
type Opened = { device: string } | { error: string };

export type SoundCheckFrame =
  | { type: 'opened'; mic: Opened; loopback: Opened }
  | { type: 'levels'; mic: number | null; loopback: number | null };

export interface CheckedSide {
  /** Why the device didn't open. */
  error: string | null;
  rms: number;
  /** Stays true once anything loud enough has arrived. */
  heard: boolean;
}

export interface SoundCheckSides {
  mic: CheckedSide;
  loopback: CheckedSide;
}

/**
 * -40 dBFS: over the hiss of an idle microphone, and well under speech or
 * anything a computer plays at a volume someone could hear.
 */
const HEARD_RMS = 0.01;

/**
 * The whole frames in `text`, and what is left of one still arriving. The
 * stream is server-sent events: `data: <json>`, then a blank line.
 */
export function takeFrames(text: string): { frames: SoundCheckFrame[]; rest: string } {
  const events = text.split('\n\n');
  const rest = events.pop() ?? '';
  const frames = events
    .filter((event) => event.startsWith('data:'))
    .map((event) => JSON.parse(event.slice(5)) as SoundCheckFrame);
  return { frames, rest };
}

const side = (opened: Opened): CheckedSide => ({
  error: 'error' in opened ? opened.error : null,
  rms: 0,
  heard: false,
});

const level = (was: CheckedSide, rms: number | null): CheckedSide =>
  rms === null ? was : { ...was, rms, heard: was.heard || rms >= HEARD_RMS };

/** The check after `frame`. Levels mean nothing until the devices have opened. */
export function applyFrame(
  sides: SoundCheckSides | null,
  frame: SoundCheckFrame,
): SoundCheckSides | null {
  if (frame.type === 'opened') {
    return { mic: side(frame.mic), loopback: side(frame.loopback) };
  }
  return (
    sides && {
      mic: level(sides.mic, frame.mic),
      loopback: level(sides.loopback, frame.loopback),
    }
  );
}

/** Run `onFrame` on each frame of a sound check's response, until it ends. */
export async function readFrames(
  body: ReadableStream<Uint8Array>,
  onFrame: (frame: SoundCheckFrame) => void,
): Promise<void> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let pending = '';
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return;
    const { frames, rest } = takeFrames(pending + decoder.decode(value, { stream: true }));
    pending = rest;
    frames.forEach(onFrame);
  }
}
