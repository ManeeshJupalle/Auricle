import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import page from '../index.html?raw';
import { SecretField } from './components/SecretField';
import { TokenPrompt } from './components/TokenPrompt';
import { useAuricle } from './store';

describe('what the browser may do with typed text', () => {
  it('has spell check off for the whole page, so no field goes to a cloud checker', () => {
    expect(page).toContain('<html lang="en" spellcheck="false">');
  });

  it('is not asked to save an API key or the access token as a password', () => {
    // Rendering to a string reads the store's initial state, not its current one.
    Object.assign(useAuricle.getInitialState(), { tokenPrompt: 'required' });
    const key = createElement(SecretField, {
      id: 'groq',
      label: 'Groq',
      used: '',
      ready: false,
      onChanged: () => {},
    });

    for (const field of [key, createElement(TokenPrompt)]) {
      const input = /<input type="password"[^>]*>/.exec(renderToStaticMarkup(field))?.[0];
      expect(input).toContain('autoComplete="one-time-code"');
    }
  });
});
