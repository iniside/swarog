import type { AlertTargets, GiftCard, LoyaltyAccount, Movement, NotificationSettings, PointsLevel, Profile, SavedAddress, SavedCard, Standing, Subscription } from '../../contract/account';
import type { Text } from '../../contract/catalog';
import { families } from './catalog';

const t = (en: string, pl: string): Text => ({ en, pl });
const DAY = 24 * 60 * 60 * 1000;

const levels: PointsLevel[] = [
  { name: t('Apprentice', 'Czeladnik'), from_points: 0, points_per_100_zl: 100 },
  { name: t('Journeyman', 'Wędrowny kowal'), from_points: 1000, points_per_100_zl: 125 },
  { name: t('Master smith', 'Mistrz kowalski'), from_points: 3000, points_per_100_zl: 150 },
];

export const SUBSCRIPTION_DISCOUNT = 10;

export const subscribable = (() => {
  // Only what is sent in a parcel: no service and no gift card.
  const ids = ['care-oil'];
  return families.filter((f) => ids.includes(f.id)).flatMap((f) => f.variants.map((v) => ({ family_id: f.id, product_id: v.product_id })));
})();

const variantOf = (family_id: string, index: number) => {
  const family = families.find((f) => f.id === family_id)!;
  return family.variants[Math.min(index, family.variants.length - 1)]!;
};

const subPrice = (price: number) => Math.round((price * (100 - SUBSCRIPTION_DISCOUNT)) / 100);

const names: Record<string, [string, string, string]> = {
  'c-anna': ['Anna', 'Kowalska', '+48 601 234 567'],
  'c-marek': ['Marek', 'Nowak', '+48 602 345 678'],
  'c-ola': ['Ola', 'Wiśniewska', '+48 603 456 789'],
};

export function seedProfile(customer_id: string, email: string, fallbackName: string, now: number): Profile {
  const [first, last, phone] = names[customer_id] ?? [fallbackName.split(' ')[0] ?? fallbackName, fallbackName.split(' ').slice(1).join(' '), ''];
  return {
    customer_id,
    first_name: first,
    last_name: last,
    email,
    phone,
    language: 'pl',
    member_since: customer_id in names ? now - 420 * DAY : now,
    password_changed_at: now - 90 * DAY,
  };
}

export function seedAddresses(customer_id: string): SavedAddress[] {
  if (customer_id === 'c-anna') {
    return [
      { id: 'a-1', label: 'Dom', is_default: true, address: { name: 'Anna Kowalska', line1: 'ul. Kowalska 12 m. 4', postcode: '31-042', city: 'Kraków', country: 'PL', phone: '+48 601 234 567' } },
      { id: 'a-2', label: 'Działka', is_default: false, address: { name: 'Anna Kowalska', line1: 'Zawoja 1452', postcode: '34-222', city: 'Zawoja', country: 'PL', phone: '+48 601 234 567' } },
    ];
  }
  if (customer_id === 'c-marek') {
    return [
      { id: 'a-3', label: 'Bistro Ogień', is_default: true, address: { name: 'Marek Nowak', company: 'Bistro Ogień sp. z o.o.', vat_id: 'PL6762481234', line1: 'ul. Józefa 8', postcode: '31-056', city: 'Kraków', country: 'PL', phone: '+48 602 345 678' } },
    ];
  }
  return [];
}

export function seedNotifications(customer_id: string): NotificationSettings {
  const on = (email: boolean, sms: boolean, push: boolean) => ({ email, sms, push });
  return {
    orders: on(true, true, false),
    back_in_stock: on(true, false, false),
    price_drops: on(customer_id === 'c-anna', false, false),
    drops: on(false, false, false),
    agent_approvals: on(true, false, customer_id === 'c-anna'),
  };
}

/** The rest of a standing follows from these, as the server works it out. */
export function standingOf({ balance, year_points, waiting }: Pick<Standing, 'balance' | 'year_points' | 'waiting'>): Standing {
  const level = levels.findLastIndex(({ from_points }) => from_points <= year_points);
  const next = levels[level + 1];
  return { balance, waiting, days_after_delivery: 30, levels, level, year_points, ...(next && { to_next_level: next.from_points - year_points }) };
}

export const NO_POINTS: LoyaltyAccount = { standing: standingOf({ balance: 0, year_points: 0, waiting: [] }), history: [] };

export function seedLoyalty(customer_id: string, now: number): LoyaltyAccount {
  if (customer_id !== 'c-anna') return NO_POINTS;
  const move = (id: string, ago: number, kind: Movement['kind'], points: number, order_id?: string): Movement => ({ id, at: new Date(now - ago * DAY).toISOString(), kind, points, ...(order_id && { order_id }) });
  const history = [
    move('p-8', 2, 'earned', 911, 'o-1003'),
    move('p-7', 9, 'earned', 640, 'o-1004'),
    move('p-6', 18, 'earned', 512, 'o-1010'),
    move('p-5', 55, 'taken_back', -689, 'o-1006'),
    move('p-4', 60, 'earned', 689, 'o-1006'),
    move('p-3', 250, 'correction', 50),
    move('p-2', 300, 'earned', 640),
  ];
  const day = (ahead: number) => new Date(now + ahead * DAY).toISOString().slice(0, 10);
  const waiting = [{ points: 512, usable_from: day(15) }, { points: 640, usable_from: day(25) }, { points: 911 }];
  return { standing: standingOf({ balance: 690, year_points: 2703, waiting }), history };
}

export function seedSubscriptions(customer_id: string, now: number): Subscription[] {
  if (customer_id !== 'c-anna') return [];
  const oil = variantOf('care-oil', 1);
  const small = variantOf('care-oil', 0);
  return [
    { id: 's-1', family_id: 'care-oil', product_id: oil.product_id, quantity: 1, interval_months: 3, next_at: now + 9 * DAY, unit_price: subPrice(oil.price), state: 'active', started_at: now - 200 * DAY },
    { id: 's-2', family_id: 'care-oil', product_id: small.product_id, quantity: 2, interval_months: 6, next_at: now + 41 * DAY, unit_price: subPrice(small.price), state: 'active', started_at: now - 150 * DAY },
    { id: 's-3', family_id: 'care-oil', product_id: small.product_id, quantity: 1, interval_months: 2, next_at: now + 70 * DAY, unit_price: subPrice(small.price), state: 'paused', started_at: now - 330 * DAY },
  ];
}

export function seedSavedCards(customer_id: string, now: number): SavedCard[] {
  if (customer_id !== 'c-anna') return [];
  const year = new Date(now).getFullYear();
  return [
    { id: 'pm-1', brand: 'visa', last_four: '1881', expiry_month: 8, expiry_year: year + 2, state: 'active', schedules: 2 },
    { id: 'pm-2', brand: 'mastercard', last_four: '4444', expiry_month: 3, expiry_year: year - 1, state: 'expired', schedules: 0 },
  ];
}

export function seedGiftCards(customer_id: string, now: number): GiftCard[] {
  if (customer_id !== 'c-anna') return [];
  return [
    {
      code: 'KOVAN-GIFT-200',
      initial: 20000,
      state: 'active',
      received_from: 'Tomek',
      message: 'Wszystkiego najlepszego. Niech się nie tępi.',
      bought: false,
      history: [{ at: now - 30 * DAY, label: t('Received from Tomek', 'Otrzymana od Tomka'), amount: 20000 }],
    },
    {
      code: 'KOVAN-GIFT-50',
      initial: 10000,
      state: 'active',
      bought: false,
      received_from: 'KOVAN',
      history: [
        { at: now - 140 * DAY, label: t('Thank-you card for a return', 'Karta z podziękowaniem za zwrot'), amount: 10000 },
        { at: now - 100 * DAY, label: t('Spent on an order: candle holder', 'Wykorzystana na zamówienie: świecznik'), amount: -5000 },
      ],
    },
    {
      code: 'KOVAN-GIFT-SPENT',
      initial: 15000,
      state: 'spent',
      bought: false,
      received_from: 'Basia',
      history: [
        { at: now - 380 * DAY, label: t('Received from Basia', 'Otrzymana od Basi'), amount: 15000 },
        { at: now - 360 * DAY, label: t('Spent on an order: paring knife 90', 'Wykorzystana na zamówienie: nóż do obierania 90'), amount: -15000 },
      ],
    },
    {
      code: 'KOVAN-GIFT-BLOCKED',
      initial: 10000,
      state: 'blocked',
      bought: false,
      received_from: 'KOVAN',
      history: [{ at: now - 60 * DAY, label: t('Received from KOVAN', 'Otrzymana od KOVAN'), amount: 10000 }],
    },
    {
      code: 'KOVAN-GIFT-CLOSED',
      initial: 5000,
      state: 'closed',
      bought: false,
      received_from: 'KOVAN',
      history: [
        { at: now - 200 * DAY, label: t('Received from KOVAN', 'Otrzymana od KOVAN'), amount: 5000 },
        { at: now - 190 * DAY, label: t('The card was closed', 'Karta została zamknięta'), amount: -5000 },
      ],
    },
  ];
}

export function seedAlertTargets(now: number): AlertTargets {
  return { price_targets: { 'axe-splitting': 65000 }, stock_since: { default: now - DAY } };
}

export const DAY_MS = DAY;
