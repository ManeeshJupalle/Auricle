import { useEffect, useState } from 'react';
import { api } from '../api';
import { applyFrame, readFrames, type CheckedSide, type SoundCheckSides } from '../soundcheck';
import { LevelBar } from './VuMeter';

/**
 * Shows that the chosen microphone and output are heard, before the first
 * meeting depends on them. The devices are open only between a press of the
 * button and the check ending: by Stop, by leaving this step, or by the
 * engine's one-minute limit. Changing a device mid-check restarts it.
 */
export function SoundCheck({ mic, loopback }: { mic: string; loopback: string }) {
  const [running, setRunning] = useState(false);
  const [sides, setSides] = useState<SoundCheckSides | null>(null);
  const [err, setErr] = useState<string | null>(null);

  // A result belongs to the devices it was heard on.
  useEffect(() => setSides(null), [mic, loopback]);

  useEffect(() => {
    if (!running) return;
    const abort = new AbortController();
    setSides(null);
    setErr(null);
    api
      .soundCheck({ mic_device: mic, loopback_device: loopback }, abort.signal)
      .then((body) => readFrames(body, (frame) => setSides((was) => applyFrame(was, frame))))
      .catch((e) => {
        if (!abort.signal.aborted) setErr((e as Error).message);
      })
      .finally(() => {
        if (!abort.signal.aborted) setRunning(false);
      });
    return () => abort.abort();
  }, [running, mic, loopback]);

  return (
    <div className="sound-check">
      <div>
        <button className="btn" onClick={() => setRunning(!running)}>
          {running ? 'Stop' : sides ? 'Check again' : 'Check sound'}
        </button>
      </div>
      <div className="status-slot" role="status">
        {err && <div className="banner">{err}</div>}
        {sides && <SoundCheckResult sides={sides} running={running} />}
      </div>
      {!sides && !running && (
        <p className="note">
          Opens your microphone for up to a minute to show that it is heard. Nothing is recorded.
        </p>
      )}
    </div>
  );
}

export function SoundCheckResult({ sides, running }: { sides: SoundCheckSides; running: boolean }) {
  return (
    <div className="sound-check-sides">
      <Side
        channel="mic"
        label="You"
        side={sides.mic}
        running={running}
        ask="Say something."
        heard="Heard you."
        silent="Heard nothing. Check that it isn't muted, or pick another microphone."
      />
      <Side
        channel="loopback"
        label="Them"
        side={sides.loopback}
        running={running}
        ask="Play a video or some music."
        heard="Heard your computer."
        silent="Heard nothing. Play something and check again."
      />
    </div>
  );
}

function Side({
  channel,
  label,
  side,
  running,
  ask,
  heard,
  silent,
}: {
  channel: string;
  label: string;
  side: CheckedSide;
  running: boolean;
  ask: string;
  heard: string;
  silent: string;
}) {
  if (side.error) {
    return (
      <div className="vu">
        <span className={`vu-label ${channel}`}>{label}</span>
        <span className="sound-check-said">Couldn&rsquo;t open it: {side.error}</span>
      </div>
    );
  }
  return (
    <LevelBar channel={channel} label={label} rms={running ? side.rms : 0}>
      <span className={`sound-check-said ${side.heard ? 'heard' : ''}`}>
        {side.heard ? heard : running ? ask : silent}
      </span>
    </LevelBar>
  );
}
