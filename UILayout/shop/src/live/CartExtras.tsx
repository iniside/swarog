import { Button } from '@kovan/ds/components/Button';
import type { Lang } from '../api/contract/catalog';
import { useI18n, useText } from '../i18n/core';
import type { CartExtra, CartLine } from './cart';
import { extrasText } from './extrasText';
import { localized } from './family';
import type { LineExtras } from './quote';

/** An extra in words, with what the customer wrote. */
export const extraName = ({ key, names, text }: CartExtra, lang: Lang) => {
  const name = localized(names, lang, key);
  return text ? extrasText[lang].written(name, text) : name;
};

/** The extras of a cart's line under it. `priced` is what the server says of them, absent while it is not known. */
export function CartExtras({ line, of, priced, money, remove }: { line: CartLine; of: string; priced?: LineExtras; money: (minor: number) => string; remove: (extra: string) => void }) {
  const { lang } = useI18n();
  const x = useText(extrasText);
  return (
    <ul aria-label={x.title} className="flex flex-col gap-2">
      {(line.extras ?? []).map((extra) => {
        const name = extraName(extra, lang);
        const had = priced?.had.find(({ key }) => key === extra.key);
        const refused = priced?.refused.find(({ key }) => key === extra.key);
        return (
          <li key={extra.key} className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex min-w-0 flex-col wrap-break-word">
              <span className="type-small">{name}</span>
              {had && <span className="type-small text-muted">{had.price === 0 ? x.costsNothing : x.price(money(had.price), line.quantity, money(had.total))}</span>}
              {extra.noReturn && !refused && <span className="type-caption text-muted">{x.noReturn}</span>}
              {refused && (
                <span className="type-small text-warning">
                  {x.refused[refused.reason] ?? x.refusedOther} {x.notCounted}
                </span>
              )}
            </div>
            <Button variant="ghost" size="sm" aria-label={x.removeFrom(name, of)} onClick={() => remove(extra.key)}>
              {x.remove}
            </Button>
          </li>
        );
      })}
    </ul>
  );
}
