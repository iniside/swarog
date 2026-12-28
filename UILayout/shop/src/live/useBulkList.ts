/** A pasted list while its page is open: its text, what its codes fit, the state of each line and what the ready ones cost the company. Nothing of it is stored. */
import { useEffect, useMemo, useRef, useState } from 'react';
import { useAccount } from './account/session';
import { checkList, lookUpCodes, quoteLines, readList, wantedLines, withoutAdded } from './bulkList';
import type { Choices, Matches } from './bulkList';
import { addMany, codeOf, useCart } from './cart';
import { familyCards } from './catalog';
import { problemOf, quoteForCompany } from './companyPrices';
import type { CompanyProblem } from './companyPrices';
import { readWithOwnHold, useHolder } from './ownHold';
import type { CartPrice, Obstacle } from './quote';

/** The least time between the last change and what is asked about it. */
const LOOKUP_DELAY_MS = 400;
const QUOTE_DELAY_MS = 250;

const NONE: Matches = new Map();

/** What the ready lines cost, or why that is not known. */
interface Quoted {
  key: string;
  price?: CartPrice;
  obstacle?: Obstacle;
  problem?: CompanyProblem;
}

/** The page mounts it anew for another company or user. */
export function useBulkList(companyId: string) {
  const { userId } = useAccount();
  const cart = useCart((s) => s.lines);
  const holder = useHolder();
  const [text, setText] = useState('');
  const [choices, setChoices] = useState<Choices>({});
  const [found, setFound] = useState<{ holder?: string; matches: Matches }>({ matches: NONE });
  const [lookup, setLookup] = useState<'going' | 'failed' | 'unsupported'>('going');
  const [quoted, setQuoted] = useState<Quoted>();
  const [tick, setTick] = useState(0);
  /** The codes were looked up again because the quote did not agree with them; once, so the two cannot go round. */
  const rechecked = useRef(false);
  const pictures = useRef(new Map<string, string | undefined>());

  // The stock was read with what this customer's own order holds.
  const matches = found.holder === holder ? found.matches : NONE;
  const list = useMemo(() => readList(text), [text]);
  const checked = useMemo(() => checkList(list.lines, matches, cart, choices), [list, matches, cart, choices]);
  const asking = checked.some(({ state }) => state.kind === 'asking');
  const missing = JSON.stringify([...new Set(list.lines.map(({ code }) => codeOf(code)))].filter((code) => !matches.has(code)));

  /** A failure is about the codes still missing: without them there is none. */
  const reading = missing === '[]' && lookup === 'failed' ? 'going' : lookup;

  useEffect(() => {
    if (missing === '[]' || holder === undefined || lookup === 'unsupported') return;
    let wanted = true;
    setLookup('going');
    const timer = setTimeout(() => {
      readWithOwnHold(() => lookUpCodes(JSON.parse(missing) as string[], () => wanted)).then(
        ({ value, held }) => {
          if (!wanted || value.kind === 'stopped') return;
          if (value.kind === 'unsupported') {
            setLookup('unsupported');
            return;
          }
          const read = [...value.matches].map(([code, match]) => [code, { ...match, products: match.products.map((one) => ({ ...one, available: one.available + held(one.productId) })) }] as const);
          setFound((before) => ({ holder, matches: new Map([...(before.holder === holder ? before.matches : NONE), ...read]) }));
        },
        () => wanted && setLookup('failed'),
      );
    }, LOOKUP_DELAY_MS);
    return () => {
      wanted = false;
      clearTimeout(timer);
    };
    // `lookup` is written here; what turns it back is `again`, with `tick`.
  }, [missing, holder, tick]);

  const lines = quoteLines(checked);
  const currency = checked.flatMap(({ state }) => (state.kind === 'ready' ? [state.product.currency] : []))[0];
  const key = JSON.stringify([currency, lines]);
  const idle = asking || lines.length === 0;

  useEffect(() => {
    if (idle) return;
    let live = true;
    const settle = (answer: Omit<Quoted, 'key'>) => setQuoted({ key, ...answer });
    const timer = setTimeout(() => {
      void readPictures(lines.map((line) => line.product_id));
      quoteForCompany(companyId, lines, currency!, undefined, userId).then(
        (answer) => {
          if (!live) return;
          const differs = answer.kind === 'changed' || (answer.obstacle?.productIds.length ?? 0) > 0;
          if (differs && !rechecked.current) {
            rechecked.current = true;
            setFound({ matches: NONE });
          } else if (answer.kind === 'changed') settle({ problem: 'failed' });
          else {
            if (!differs) rechecked.current = false;
            settle({ price: answer.price, obstacle: answer.obstacle });
          }
        },
        (error) => live && settle({ problem: problemOf(error) }),
      );
    }, QUOTE_DELAY_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
    // The lines and their currency are in `key`.
  }, [key, idle, companyId, userId]);

  /** A picture that was not read is left out: the line goes into the cart without it. */
  async function readPictures(productIds: string[]) {
    const wanted = productIds.filter((id) => !pictures.current.has(id));
    if (wanted.length === 0) return;
    for (const id of wanted) pictures.current.set(id, undefined);
    try {
      for (const { productIds: ids, card } of await familyCards(wanted)) for (const id of ids) pictures.current.set(id, card.image?.path);
    } catch {
      for (const id of wanted) pictures.current.delete(id);
    }
  }

  const quote = !idle && quoted?.key === key ? quoted : undefined;
  const addable = !idle && !quote?.obstacle?.productIds.length;

  return {
    text,
    list,
    checked,
    matches,
    lookup: reading,
    asking,
    ready: lines.length,
    quote,
    addable,
    write(next: string) {
      rechecked.current = false;
      setText(next);
    },
    choose: (code: string, productId: string) => setChoices((before) => ({ ...before, [codeOf(code)]: productId })),
    /** Asks again; codes that were found stay when only the rest failed. */
    again() {
      rechecked.current = false;
      if (reading === 'going') setFound({ matches: NONE });
      setLookup('going');
      setTick((n) => n + 1);
    },
    /** Puts the ready lines into the cart and leaves the others in the text; answers how many products went in and how many the cart refused. */
    add(): { added: number; refused: number } {
      if (!addable) return { added: 0, refused: 0 };
      const own = new Set(useCart.getState().lines.flatMap((line) => (line.image === undefined ? [] : [line.productId])));
      const { added, refused } = addMany(wantedLines(checked, (id) => (own.has(id) ? undefined : pictures.current.get(id))));
      setText(withoutAdded(text, checked, added));
      return { added: added.length, refused: refused.length };
    },
  };
}
