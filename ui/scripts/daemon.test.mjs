import { afterEach, describe, expect, it, vi } from 'vitest';
import { daemonUrl } from './daemon.mjs';

/** The daemons that answer, by origin, each with its process id. */
const running = (pids) => {
  const answer = vi.fn(async (url) => {
    const pid = pids[new URL(url).origin];
    if (!pid) throw new TypeError('fetch failed');
    return { json: async () => ({ pid }) };
  });
  vi.stubGlobal('fetch', answer);
  return answer;
};

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('the daemon a script drives', () => {
  it('has to be named, and is never the one on the default port', async () => {
    const asked = running({});
    await expect(daemonUrl('')).rejects.toThrow('AURICLE_URL');
    await expect(daemonUrl('http://127.0.0.1:4820')).rejects.toThrow('4820 is refused');
    await expect(daemonUrl('http://localhost:4820/')).rejects.toThrow('4820 is refused');
    expect(asked).not.toHaveBeenCalled();
  });

  it('is not the one on the default port behind another address', async () => {
    // `npm run dev` passes requests on to it.
    running({ 'http://127.0.0.1:4820': 7, 'http://localhost:5173': 7 });
    await expect(daemonUrl('http://localhost:5173')).rejects.toThrow('4820 is refused');
  });

  it('is any other, whether or not the default one is running', async () => {
    running({ 'http://127.0.0.1:4820': 7, 'http://127.0.0.1:4899': 8 });
    expect(await daemonUrl('http://127.0.0.1:4899/')).toBe('http://127.0.0.1:4899');
    running({ 'http://127.0.0.1:4899': 8 });
    expect(await daemonUrl('http://127.0.0.1:4899/')).toBe('http://127.0.0.1:4899');
  });
});
