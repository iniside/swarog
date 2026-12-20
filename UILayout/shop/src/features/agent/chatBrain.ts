import type { Family, Text } from '../../api/contract/catalog';
import { findVariantSync } from '../../api/catalog';
import { families } from '../../api/mock/seed/catalog';
import { findOrder, orders } from '../../api/orders';
import { useCart } from '../../state/cart';
import type { CartItem } from '../../state/cart';
import { logAction, say } from '../../state/chat';
import { emit } from '../../state/hood';
import { useLists, COMPARE_LIMIT } from '../../state/lists';
import { useSession } from '../../state/session';
import { chatReplies, moneyText, orderStateText } from '../../i18n/agentChat';
import { parseIntent } from '../intent';

export interface BrainContext {
  navigate: (to: string) => void;
  here: () => string;
}

const DEFAULT_KIT_BUDGET = 120000;
const RETURN_ORDER_ID = 'o-1004';

const productWords: [RegExp, string][] = [
  [/\bchef|szef/i, 'chef-210'],
  [/santoku/i, 'santoku-165'],
  [/paring|obiera/i, 'paring-90'],
  [/bread|chleb/i, 'bread-240'],
  [/cleaver|tasak/i, 'cleaver-180'],
  [/cr[eê]pe|naleśnik|nalesnik/i, 'pan-crepe'],
  [/skillet|ogniskow|campfire/i, 'pan-fire'],
  [/hatchet|toporek/i, 'hatchet'],
  [/splitting|\baxe\b|siekier/i, 'axe-splitting'],
  [/poker|pogrzebacz/i, 'fire-poker'],
  [/tongs|szczyp/i, 'fire-tongs'],
  [/\bhooks?\b|\bhak|listw/i, 'hook-rail'],
  [/candle|świecz|swiecz/i, 'candle-holder'],
  [/\boil\b|olej/i, 'care-oil'],
  [/sharpening|ostrzeni/i, 'sharpening'],
  [/\bpans?\b|patelni/i, 'pan-carbon'],
];

const kitFamilies = ['chef-210', 'pan-carbon', 'care-oil', 'paring-90', 'santoku-165', 'bread-240', 'hook-rail', 'pan-crepe'];

const is = {
  pay: /\b(pay|checkout|check out|buy it)\b|zapła|zaplac|płać|placi|do kasy|\bkasa\b/i,
  ret: /\breturn|zwr[oó]t|zwróc|zwroc|odeślij|odeslij/i,
  order: /\border|\btrack|parcel|delivery|zamówieni|zamowieni|paczk|przesyłk|przesylk/i,
  kit: /\b(set|kit|starter|bundle)\b|zestaw|skompletuj|komplet|na start/i,
  compare: /compare|\bvs\.?\b|versus|porówn|porown/i,
  stock: /in stock|available|dostępn|dostepn|na stanie|od ręki/i,
};

const wait = (ms: number) => new Promise<void>((resolve) => window.setTimeout(resolve, ms));

function family(id: string): Family | undefined {
  return families.find((f) => f.id === id);
}

function mentioned(text: string): Family[] {
  const hits: { at: number; id: string }[] = [];
  for (const [pattern, id] of productWords) {
    const m = pattern.exec(text);
    if (m && !hits.some((h) => h.id === id)) hits.push({ at: m.index, id });
  }
  const specificPan = hits.some((h) => h.id === 'pan-crepe' || h.id === 'pan-fire');
  const clean = specificPan && !/carbon|węglow|weglow/i.test(text) ? hits.filter((h) => h.id !== 'pan-carbon') : hits;
  return clean
    .sort((a, b) => a.at - b.at)
    .map((h) => family(h.id))
    .filter((f): f is Family => Boolean(f));
}

function track(name: string, plain: Text, payload: unknown) {
  emit({ name, plain, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload, proposed: true });
}

function go(ctx: BrainContext, to: string, label: Text, extraUndo?: () => void) {
  const back = ctx.here();
  ctx.navigate(to);
  logAction(label, () => {
    extraUndo?.();
    ctx.navigate(back);
  });
}

export function buildKit(budget: number, current: CartItem[]): { after: CartItem[]; total: number; notes: Text[] } {
  const notes: Text[] = [chatReplies.kitNoteStock];
  const after: CartItem[] = [];
  let total = 0;
  let kept = false;
  for (const id of kitFamilies) {
    const fam = family(id);
    if (!fam || fam.source !== 'own' || fam.kind !== 'product') continue;
    const cheapest = fam.variants.filter((v) => v.stock > 0).sort((a, b) => a.price - b.price)[0];
    if (!cheapest) continue;
    const mineItem = current.find((i) => {
      const found = findVariantSync(i.product_id);
      return found?.family.id === id && found.variant.stock > 0;
    });
    const mine = mineItem ? findVariantSync(mineItem.product_id)?.variant : undefined;
    if (mine && mineItem && total + mine.price <= budget) {
      after.push({ ...mineItem, quantity: 1 });
      total += mine.price;
      kept = true;
      continue;
    }
    if (total + cheapest.price > budget) continue;
    if (mine) notes.push(chatReplies.kitNoteCheaper(fam.name));
    after.push({ product_id: cheapest.product_id, quantity: 1 });
    total += cheapest.price;
  }
  if (current.some((i) => findVariantSync(i.product_id)?.family.source === 'partner')) notes.push(chatReplies.kitNotePartner);
  if (kept) notes.push(chatReplies.kitNoteKept);
  return { after, total, notes };
}

function needSignIn(): boolean {
  if (useSession.getState().customer) return false;
  say(chatReplies.signInFirst, { kind: 'link', to: '/signin', label: chatReplies.signInLink });
  return true;
}

async function whereIsMyOrder(ctx: BrainContext) {
  if (needSignIn()) return;
  const customer = useSession.getState().customer;
  if (!customer) return;
  try {
    const list = await orders.list(customer.id);
    const latest = list[0];
    if (!latest) {
      say(chatReplies.orderNone);
      return;
    }
    go(ctx, `/account/orders/${latest.id}`, chatReplies.orderLog(latest.number));
    track('agent.order_looked_up', { en: 'The assistant looked up the latest order', pl: 'Asystent sprawdził ostatnie zamówienie' }, { order_id: latest.id, state: latest.state });
    say(chatReplies.orderFound(latest.number, orderStateText[latest.state]), { kind: 'order', order_id: latest.id });
  } catch {
    say(chatReplies.ordersDown);
  }
}

function startReturn(ctx: BrainContext) {
  if (needSignIn()) return;
  const order = findOrder(RETURN_ORDER_ID);
  const number = order?.number ?? 'KV-1004';
  const pan = order?.lines.find((l) => l.family_id.startsWith('pan'));
  go(ctx, `/account/orders/${RETURN_ORDER_ID}/return`, chatReplies.returnLog(number));
  track('agent.return_opened', { en: 'The assistant opened a return form for the customer to send', pl: 'Asystent otworzył formularz zwrotu do wysłania przez klienta' }, { order_id: RETURN_ORDER_ID, product_id: pan?.product_id });
  say(chatReplies.returnStart(number), { kind: 'return', order_id: RETURN_ORDER_ID, product_id: pan?.product_id });
}

function handToCheckout(ctx: BrainContext) {
  const empty = useCart.getState().items.length === 0;
  go(ctx, empty ? '/cart' : '/checkout', empty ? chatReplies.cartLog : chatReplies.payLog);
  track('agent.payment_left_to_customer', { en: 'The assistant refused to pay and opened checkout for the customer', pl: 'Asystent odmówił płatności i otworzył kasę dla klienta' }, { cart_items: useCart.getState().items.length, pays: 'customer' });
  say(empty ? chatReplies.payEmpty : chatReplies.pay);
}

function proposeKit(text: string) {
  const budget = parseIntent(text).max_price ?? DEFAULT_KIT_BUDGET;
  const before = useCart.getState().items;
  const kit = buildKit(budget, before);
  if (kit.after.length < 2) {
    say(chatReplies.kitNone(moneyText(budget)));
    return;
  }
  track('agent.cart_proposed', { en: 'The assistant proposed a cart for the customer to accept', pl: 'Asystent zaproponował koszyk do akceptacji klienta' }, { budget, total: kit.total, items: kit.after });
  say(chatReplies.kit(moneyText(budget)), { kind: 'cart-diff', before, after: kit.after, budget, notes: kit.notes, status: 'proposed' });
}

function compare(ctx: BrainContext, found: Family[]) {
  const picked = found.slice(0, COMPARE_LIMIT);
  const [a, b] = picked;
  if (!a || !b) {
    say(chatReplies.compareNeedTwo);
    return;
  }
  const previous = useLists.getState().compare;
  useLists.setState({ compare: picked.map((f) => f.id) });
  go(ctx, '/compare', chatReplies.compareLog(a.name, b.name), () => useLists.setState({ compare: previous }));
  track('agent.compare_set', { en: 'The assistant set the comparison list', pl: 'Asystent ustawił listę porównania' }, { family_ids: picked.map((f) => f.id), previous });
  say(chatReplies.compare(a.name, b.name));
}

function browse(ctx: BrainContext, text: string): boolean {
  const intent = parseIntent(text);
  const stock = is.stock.test(text);
  if (!intent.category && intent.max_price === undefined && !stock) return false;
  const params = new URLSearchParams();
  if (intent.category) params.set('category', intent.category);
  if (intent.max_price !== undefined) params.set('max', String(intent.max_price));
  if (stock) params.set('stock', '1');
  const parts = stock ? [...intent.understood, chatReplies.inStock] : intent.understood;
  go(ctx, `/products?${params.toString()}`, chatReplies.browseLog(parts));
  track('agent.catalog_filtered', { en: 'The assistant filtered the catalogue', pl: 'Asystent przefiltrował katalog' }, Object.fromEntries(params));
  say(chatReplies.browse(parts));
  return true;
}

export async function handleChat(text: string, ctx: BrainContext): Promise<void> {
  await wait(700);
  const found = mentioned(text);
  if (is.pay.test(text) && !is.ret.test(text)) return handToCheckout(ctx);
  if (is.ret.test(text)) return startReturn(ctx);
  if (is.order.test(text) && found.length === 0) return whereIsMyOrder(ctx);
  if (is.kit.test(text)) return proposeKit(text);
  if (is.compare.test(text)) return compare(ctx, found);
  const first = found[0];
  if (first && parseIntent(text).max_price === undefined) {
    go(ctx, `/product/${first.id}`, chatReplies.productLog(first.name));
    track('agent.product_opened', { en: 'The assistant opened a product page', pl: 'Asystent otworzył stronę produktu' }, { family_id: first.id });
    say(chatReplies.product(first.name));
    return;
  }
  if (browse(ctx, text)) return;
  const q = text.trim().slice(0, 80);
  go(ctx, `/search?q=${encodeURIComponent(q)}`, chatReplies.searchLog(q));
  track('agent.search', { en: 'The assistant searched the shop', pl: 'Asystent przeszukał sklep' }, { q });
  say(chatReplies.search(q));
}
