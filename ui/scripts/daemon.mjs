// Which daemon these scripts drive. They change settings, record, and send
// transcripts to cloud providers, so never the Auricle in daily use.

const pidAt = async (origin) => (await (await fetch(`${origin}/api/v1/health`)).json()).pid;

/** Whether `url` is the daemon on the default port, or passes requests on to it. */
async function isDaily(url) {
  if (new URL(url).port === '4820') return true;
  const daily = await pidAt('http://127.0.0.1:4820').catch(() => null);
  return daily !== null && (await pidAt(new URL(url).origin)) === daily;
}

export async function daemonUrl(url = process.env.AURICLE_URL) {
  if (!url || (await isDaily(url))) {
    throw new Error(
      'Set AURICLE_URL to a test daemon on a spare port. Port 4820 is refused: it is the ' +
        'Auricle you use. So is `npm run dev`, which talks to it. To start a test daemon, ' +
        'point LOCALAPPDATA at an empty folder and run `auricle serve --bind 127.0.0.1:4899`.',
    );
  }
  return new URL(url).origin;
}
