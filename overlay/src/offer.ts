// The page of the offer to record a call. The Rust side decides every word
// and when the window shows; this renders the latest state it sends and
// passes back which button was pressed.
import '@fontsource/geist-sans/400.css';
import '@fontsource/geist-sans/500.css';
import './styles.css';
import './offer.css';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

interface OfferView {
  kind: 'asking' | 'starting' | 'recording';
  text: string;
  hint: string;
  theme: string;
}

const offer = document.getElementById('offer')!;
const text = offer.querySelector<HTMLElement>('.offer-text')!;
const hint = offer.querySelector<HTMLElement>('.offer-hint')!;

void listen<OfferView>('offer', ({ payload }) => {
  document.documentElement.dataset.theme = payload.theme;
  offer.dataset.kind = payload.kind;
  text.textContent = payload.text;
  hint.textContent = payload.hint;
  hint.hidden = payload.hint === '';
  offer.hidden = false;
});

const answer = (record: boolean) => () => void invoke('offer_answer', { record });
document.getElementById('record')!.addEventListener('click', answer(true));
document.getElementById('later')!.addEventListener('click', answer(false));
