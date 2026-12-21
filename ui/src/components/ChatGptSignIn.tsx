import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from '../api';
import type { ChatGptStatus, Settings as SettingsMap } from '../types';

/** How often to ask whether the browser has finished a sign-in. */
const POLL_MS = 2000;

/**
 * The model to show as picked: the one in use (saved here, else the engine's
 * own), else the first the plan offers. Empty while there is none of these.
 */
export function chatGptModel(inUse: string, offered: string[]): string {
  return inUse || offered[0] || '';
}

/**
 * Sign in with ChatGPT (Settings, with summaries set to ChatGPT). The engine
 * opens OpenAI's sign-in page in the default browser and finishes the
 * sign-in when the browser comes back to it; this polls until it has.
 */
export function ChatGptSignIn({
  settings,
  saved,
  save,
  onChanged,
}: {
  settings: SettingsMap;
  saved: string | null;
  save: (patch: SettingsMap) => void;
  onChanged: () => void;
}) {
  const [status, setStatus] = useState<ChatGptStatus | null>(null);
  const [models, setModels] = useState<string[]>([]);
  const [labels, setLabels] = useState<Record<string, string>>({});
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // The parent makes these afresh on every render; the effects below want
  // the latest without starting over each time.
  const onChangedRef = useRef(onChanged);
  const saveRef = useRef(save);
  onChangedRef.current = onChanged;
  saveRef.current = save;

  const refresh = useCallback(
    () =>
      api.chatgpt().then(
        (s) => setStatus(s),
        (e: Error) => setErr(e.message),
      ),
    [],
  );

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // While the browser is out signing in, ask every few seconds. Once it is
  // back, the providers list changes too.
  const signingIn = status?.signing_in ?? false;
  useEffect(() => {
    if (!signingIn) return;
    const timer = setInterval(() => {
      api.chatgpt().then(
        (s) => {
          setStatus(s);
          if (!s.signing_in) onChangedRef.current();
        },
        () => {},
      );
    }, POLL_MS);
    return () => clearInterval(timer);
  }, [signingIn]);

  const signedIn = status?.signed_in ?? false;
  useEffect(() => {
    if (!signedIn) return;
    api.chatgptModels().then(
      (m) => {
        setModels(m.models);
        setLabels(m.labels);
        setModelsError(null);
      },
      (e: Error) => setModelsError(e.message),
    );
  }, [signedIn]);

  // With no model in use yet, the first the plan offers becomes it.
  const inUse =
    typeof settings.chatgpt_model === 'string' ? settings.chatgpt_model : (status?.model ?? '');
  const model = chatGptModel(inUse, models);
  useEffect(() => {
    if (signedIn && !inUse && model) saveRef.current({ chatgpt_model: model });
  }, [signedIn, inUse, model]);

  const signIn = () => {
    setBusy(true);
    setErr(null);
    api
      .chatgptSignIn()
      .then(() => refresh())
      .catch((e: Error) => setErr(e.message))
      .finally(() => setBusy(false));
  };

  const signOut = () => {
    setBusy(true);
    setErr(null);
    api
      .chatgptSignOut()
      .then((r) => {
        if (!r.revoked) {
          setErr(
            'Signed out here. OpenAI did not confirm it ended the sign-in; you can remove ' +
              'Auricle from your ChatGPT account settings.',
          );
        }
        return refresh();
      })
      .then(() => onChangedRef.current())
      .catch((e: Error) => setErr(e.message))
      .finally(() => setBusy(false));
  };

  const choices = model && !models.includes(model) ? [model, ...models] : models;
  const noticeSeen = settings.chatgpt_notice_seen === true;

  // A fragment: its rows sit in the Settings panel as its own rows do.
  return (
    <>
      {signedIn && !noticeSeen && (
        <div className="chatgpt-notice" role="note">
          <strong>You&rsquo;re using your ChatGPT plan</strong>
          <p>
            Summaries, titles, and Copilot answers now count against your ChatGPT plan&rsquo;s usage
            limits. You can see, and cap, what Auricle uses in ChatGPT&rsquo;s settings.
          </p>
          <button className="btn" onClick={() => save({ chatgpt_notice_seen: true })}>
            Got it
          </button>
        </div>
      )}
      {signedIn ? (
        <>
          <div className="chatgpt-account">
            <span className="dot ok" />
            <span>
              Signed in{status?.email ? ` as ${status.email}` : ''} &middot; Using ChatGPT plan
              &middot;{' '}
              <a href={status?.manage_usage_url} target="_blank" rel="noreferrer">
                Manage usage
              </a>
            </span>
            <button className="secret-remove" onClick={signOut} disabled={busy}>
              Sign out
            </button>
          </div>
          <label>
            <span>ChatGPT model</span>
            <select
              value={model}
              onChange={(e) => save({ chatgpt_model: e.target.value })}
              disabled={choices.length === 0}
            >
              {choices.length === 0 && <option value="">Loading the plan&rsquo;s models…</option>}
              {choices.map((id) => (
                <option key={id} value={id}>
                  {labels[id] ?? id}
                </option>
              ))}
            </select>
            {saved === 'chatgpt_model' && <span className="saved">Saved</span>}
          </label>
          {modelsError && (
            <p className="note">ChatGPT didn&rsquo;t list its models: {modelsError}</p>
          )}
        </>
      ) : (
        <>
          <div className="chatgpt-account">
            <button className={`btn ${signingIn ? '' : 'accent'}`} onClick={signIn} disabled={busy}>
              {signingIn ? 'Start over' : 'Continue with ChatGPT'}
            </button>
            {signingIn && status?.sign_in_url && (
              <a href={status.sign_in_url} target="_blank" rel="noreferrer">
                Open the sign-in page again
              </a>
            )}
          </div>
          <p className="note">
            {signingIn
              ? 'Finish signing in in your browser; this page follows along. If OpenAI shows an ' +
                'error instead, start over, with the account that has the plan.'
              : 'Sign in with your ChatGPT account and summaries, titles, and Copilot answers use ' +
                'your plan instead of an API key. Plus and Pro plans can be used this way; Free ' +
                'plans can’t. The sign-in is kept in Windows Credential Manager.'}
          </p>
        </>
      )}
      <div className="status-slot chatgpt-status" role="status">
        {(err ?? status?.error) && <div className="banner compact">{err ?? status?.error}</div>}
      </div>
    </>
  );
}
