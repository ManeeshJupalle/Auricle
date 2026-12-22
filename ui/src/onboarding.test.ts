import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { Onboarding } from './views/Onboarding';

let step = 'welcome';
// Rendering to a string can't press Continue, so setup starts at the step asked for.
vi.mock('react', async (original) => {
  const react = await original<typeof import('react')>();
  return {
    ...react,
    useState: (initial: unknown) => react.useState(initial === 'welcome' ? step : initial),
  };
});

const text = (at: string): string => {
  step = at;
  return renderToStaticMarkup(createElement(Onboarding, { onDone: () => {} }));
};

describe('setup on this machine', () => {
  it('promises only what holds for every Ollama model, as some run in its cloud', () => {
    expect(text('mode')).toContain('Your audio stays on this computer.');
    expect(text('done')).toContain('your audio stays on this computer.');
    expect(text('done')).toContain('Ollama will write summaries and answers.');
    for (const at of ['mode', 'done']) {
      expect(text(at)).not.toMatch(/nothing leaves this computer/i);
    }
  });
});
