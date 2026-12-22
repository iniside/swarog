/** The 3D view, in a module of its own: `three` loads with it. */
import type { ReactNode } from 'react';
import { Viewer3D } from '@kovan/ds/components/Viewer3D';
import { useText } from '../i18n/core';
import { liveText } from './text';

export default function ModelView({ model, alt, stand }: { model: string; alt: string; stand: (state: 'loading' | 'failed') => ReactNode }) {
  const x = useText(liveText);
  return <Viewer3D model={model} alt={alt} stand={stand} labels={{ ...x.viewer, unavailable: x.modelUnavailable }} />;
}
