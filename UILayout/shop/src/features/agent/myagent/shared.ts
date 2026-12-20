import { useToast } from '@kovan/ds/components/Overlay';
import type { Lang, Text } from '../../../api/contract/catalog';
import { families } from '../../../api/mock/seed/catalog';
import { useT, useText } from '../../../i18n';
import { myAgentText } from '../../../i18n/myAgent';
import { clock } from '../../../state/clock';
import { emit } from '../../../state/hood';
import type { SystemId } from '../../../state/hood';

export const toZl = (minor: number) => Math.round(minor / 100);
export const fromZl = (zl: number) => Math.round(zl) * 100;

export function useAgo() {
  const { lang } = useT();
  const x = useText(myAgentText);
  return (at: number) => {
    const diff = clock.now() - at;
    if (diff < 60 * 1000) return x.ago.now;
    const rtf = new Intl.RelativeTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { numeric: 'auto' });
    const min = Math.round(diff / 60000);
    if (min < 60) return rtf.format(-min, 'minute');
    const hours = Math.round(min / 60);
    if (hours < 24) return rtf.format(-hours, 'hour');
    return rtf.format(-Math.round(hours / 24), 'day');
  };
}

export function useFailToast() {
  const toast = useToast();
  const { t } = useT();
  return (title?: string) => toast({ title: title ?? t.state.errorTitle, body: t.state.errorBody, tone: 'danger' });
}

export function report(name: string, plain: Text, payload: unknown, proposed: boolean, path: SystemId[] = ['shop', 'swarog']) {
  emit({ name, plain, source: path[0], destination: path[path.length - 1], path, payload, proposed });
}

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

export const orderNumber = (id: string) => `KV-${id.replace(/^o-/, '')}`;

export function catalogFamilyName(id: string, lang: Lang): string | undefined {
  return families.find((f) => f.id === id)?.name[lang];
}
