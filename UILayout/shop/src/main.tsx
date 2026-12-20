import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import '@kovan/ds/fonts';
import { Root } from './app/Root';
import { demoStates, enterDemoState } from './demo/states';
import './styles.css';

// A hook for scripted checks of the demo: lists the demo states and enters one by id (returns its path).
Object.assign(window, {
  kovanDemo: {
    states: () => demoStates.map((s) => ({ id: s.id, group: s.group.en, label: s.label.en, path: s.path })),
    enter: (id: string) => {
      const state = demoStates.find((s) => s.id === id);
      return state ? enterDemoState(state) : undefined;
    },
  },
});

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
