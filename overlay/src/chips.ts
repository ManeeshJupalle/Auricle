// Context chips — the honesty affordance: they state exactly what the
// ask actually captured, derived from the engine's ask_started SSE event
// (never from what the overlay merely intended to send).

import type { Chip } from './state';

export interface AskStartedInfo {
  screen: { window_title: string; app_name: string } | null;
  transcript_segments: number | null;
  /** The window the engine read; an engine before 0.5.6 doesn't say. */
  transcript_window_min?: number | null;
}

// Round 2: 34 amputated browser titles ("…- Jira - G…"); the chip row
// wraps, so longer labels cost a second line at worst.
const TITLE_MAX = 48;

/**
 * The transcript chip names the window the engine reports it read, which is
 * shorter when the answer comes from this machine. `windowMin`, the
 * overlay's own copy in overlay.toml (default 10, the engine's default), is
 * for an engine that doesn't report it.
 */
export function deriveChips(info: AskStartedInfo, windowMin: number): Chip[] {
  const shownMin = info.transcript_window_min ?? windowMin;
  const chips: Chip[] = [];
  if (info.screen) {
    let title = info.screen.window_title.trim();
    if (title.length > TITLE_MAX) title = `${title.slice(0, TITLE_MAX - 1)}…`;
    // The window title is what the user recognizes; the app name only
    // adds signal when the title doesn't already carry it.
    const app = info.screen.app_name.trim();
    const label =
      title === '' ? app : title.toLowerCase().includes(app.toLowerCase()) ? title : `${app} — ${title}`;
    chips.push({ icon: 'screen', label });
  }
  if (info.transcript_segments !== null) {
    chips.push({
      icon: 'transcript',
      label:
        info.transcript_segments === 0
          ? 'transcript: empty window'
          : `transcript: last ${shownMin} min · ${info.transcript_segments} segments`,
    });
  }
  return chips;
}
