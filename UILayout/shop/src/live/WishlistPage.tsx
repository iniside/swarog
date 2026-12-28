import { useEffect, useState } from 'react';
import { Link } from 'react-router';
import { ProductRow } from '@kovan/ds/components/Browse';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { Price, StockIndicator } from '@kovan/ds/components/Product';
import { Empty } from '../app/StateView';
import { useStock } from '../features/stock';
import { browseText } from '../i18n/browse';
import { useI18n, useText } from '../i18n/core';
import { percentOff } from '../lib/reduction';
import { session } from './account/session';
import { PublicPricesNote } from './CompanyParts';
import { placed, summary } from './cards';
import type { LiveCard } from './catalog';
import { localized } from './family';
import { cardsOf, refreshWishes, setWish, useWishes, wishedIds } from './wishes';
import { wishText } from './wishText';

interface RowProps {
  card: LiveCard;
  /** The wished products of this family. */
  ids: string[];
  browserOnly: boolean;
}

function Row({ card, ids, browserOnly }: RowProps) {
  const { t, lang, moneyIn } = useI18n();
  const x = useText(wishText);
  const text = useText(browseText);
  const stockOf = useStock();
  const toast = useToast();
  const name = localized(card.names, lang, card.name);
  const onSale = ids.find((id) => card.variants.some((v) => v.id === id));
  const shown = onSale === undefined ? undefined : placed(card);
  const level = shown && stockOf(shown.stock);
  const only = shown?.prices.length === 1 ? shown.prices[0]! : undefined;
  const off = only && percentOff(only.price, only.lowestPrice);
  const wish = { familyId: card.id, productId: ids[0]!, productIds: ids };
  const remove = async () => {
    // Undo is for whoever removed, not for whoever is there when it is pressed.
    const by = session.state.getState().userId;
    const outcome = await setWish(wish, false, { by });
    if (outcome === 'failed') toast({ tone: 'danger', title: x.removeFailed, body: name });
    if (outcome !== 'done') return;
    const undo = async () => {
      const again = await setWish(wish, true, { by, orKeep: true });
      if (again === 'failed' || again === 'full') toast({ tone: 'danger', title: again === 'full' ? x.full : x.addFailed, body: name });
    };
    toast({ tone: 'info', title: text.wish.removed(name), actionLabel: text.quick.undo, onAction: () => void undo() });
  };
  const to = `/product/${encodeURIComponent(onSale ?? ids[0]!)}`;
  return (
    <ProductRow
      name={name}
      subtitle={summary(localized(card.tagline, lang))}
      shape="neutral"
      reason={browserOnly ? x.browserOnly : undefined}
      price={
        shown ? (
          <Price
            amount={shown.prices.map(({ price, currency, from }) => (from ? `${t.product.from} ${moneyIn(price, currency)}` : moneyIn(price, currency))).join(' / ')}
            reduction={off === undefined ? undefined : { lowest: moneyIn(only!.lowestPrice!, only!.currency), label: t.product.lowestBefore, current: t.product.priceNow }}
          />
        ) : null
      }
      stock={level ? <StockIndicator tone={level.tone} label={level.label} /> : <StockIndicator tone="neutral" label={x.offSale} />}
      link={(children, className) => (
        <Link to={to} className={className}>
          {children}
        </Link>
      )}
      actions={
        <>
          <Link to={to} aria-label={`${x.view}: ${name}`} className={buttonClass({ variant: 'primary', size: 'sm', className: 'focus-ring' })}>
            {x.view}
          </Link>
          <Button variant="ghost" size="sm" aria-label={text.wish.removeFor(name)} onClick={() => void remove()}>
            {text.wish.remove}
          </Button>
        </>
      }
    />
  );
}

/** The cards of what is on the list, read when the page opens and when something it has no card for appears. */
function useCards(ids: string[]) {
  const families = useWishes((state) => state.families);
  const unknown = useWishes((state) => state.unknown);
  const [cards, setCards] = useState<Record<string, LiveCard>>({});
  const [failed, setFailed] = useState(false);
  const [turn, setTurn] = useState(0);
  const missing = ids.some((id) => !unknown[id] && !cards[families[id] ?? '']);
  useEffect(() => {
    if (!missing) return;
    setFailed(false);
    cardsOf(ids).then(
      (answer) => setCards((known) => ({ ...known, ...Object.fromEntries(answer.map(({ card }) => [card.id, card])) })),
      () => setFailed(true),
    );
  }, [missing, ids.join('\n'), turn]);
  /** One row for each family, where its newest wish stands. */
  const rows = [...new Set(ids.flatMap((id) => (cards[families[id] ?? ''] ? [families[id]!] : [])))].map((family) => ({ card: cards[family]!, ids: ids.filter((id) => families[id] === family) }));
  return { rows, loading: missing && !failed, failed: missing && failed, retry: () => setTurn((n) => n + 1) };
}

export function WishlistPage() {
  const { t } = useI18n();
  const x = useText(wishText);
  const text = useText(browseText);
  const mode = useWishes((state) => state.mode);
  const account = useWishes((state) => state.account);
  const copy = useWishes((state) => state.copy);
  const user = useWishes((state) => state.user);
  const ids = wishedIds({ account, copy, user });
  const { rows, loading, failed, retry } = useCards(ids);
  // The list may have changed on another device.
  useEffect(() => void refreshWishes(), []);
  const banner = (title: string, again: () => void) => (
    <Banner tone="danger" title={title} action={<Button variant="secondary" onClick={again}>{t.state.retry}</Button>}>
      {x.loadFailed}
    </Banner>
  );
  const empty = rows.length === 0 && !loading && !failed && (mode === 'browser' || mode === 'account');
  return (
    <div className="flex flex-col gap-6">
      <h1 className="type-display-xl">{text.wish.title}</h1>
      <PublicPricesNote />
      {mode === 'failed' && banner(x.loadFailedTitle, () => void refreshWishes())}
      {failed && banner(x.loadFailedTitle, retry)}
      {rows.length === 0 && (loading || mode === 'unknown') && !failed && (
        <div role="status" aria-label={t.state.loading} className="flex flex-col gap-4">
          <Skeleton className="h-40 w-full" />
          <Skeleton className="h-40 w-full" />
        </div>
      )}
      {empty && (
        <Empty
          title={text.wish.emptyTitle}
          body={text.wish.emptyBody}
          action={
            <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg', className: 'focus-ring' })}>
              {text.wish.browse}
            </Link>
          }
        />
      )}
      {rows.length > 0 && (
        <>
          <p aria-live="polite" className="type-body text-muted">
            {text.wish.count(rows.length)}
          </p>
          <ul className="flex flex-col gap-4">
            {rows.map((row) => (
              <li key={row.card.id}>
                <Row {...row} browserOnly={account !== undefined && !row.ids.some((id) => account.includes(id))} />
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}
