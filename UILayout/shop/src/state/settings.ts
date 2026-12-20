import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import type { Lang } from '../api/contract/catalog';

export type Skin = 'forge' | 'paper' | 'pop';
export type Mode = 'dark' | 'light';
export type View = 'b2c' | 'b2b';

interface Settings {
  skin: Skin;
  mode: Mode;
  lang: Lang;
  view: View;
  hood: boolean;
  set: (patch: Partial<Omit<Settings, 'set'>>) => void;
}

export const useSettings = create<Settings>()(
  persist(
    (set) => ({
      skin: 'forge',
      mode: 'dark',
      lang: 'en',
      view: 'b2c',
      hood: false,
      set: (patch) => set(patch),
    }),
    { name: 'kovan-settings' },
  ),
);

export function applySettings(settings: Pick<Settings, 'skin' | 'mode' | 'lang'>) {
  const root = document.documentElement;
  root.dataset.skin = settings.skin;
  root.dataset.mode = settings.mode;
  root.lang = settings.lang;
}
