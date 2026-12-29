import type { AlertTargets, GiftCard, LoyaltyAccount, NotificationSettings, Profile, SavedAddress, SavedCard, Subscription, Tier } from '../../contract/account';
import type { Text } from '../../contract/catalog';
import { families } from './catalog';

const t = (en: string, pl: string): Text => ({ en, pl });
const DAY = 24 * 60 * 60 * 1000;

export const tiers: Tier[] = [
  {
    id: 'apprentice',
    name: t('Apprentice', 'Czeladnik'),
    threshold: 0,
    perks: [t('1 point for every 1 zł', '1 punkt za każdą złotówkę'), t('Care guide with every blade', 'Poradnik pielęgnacji do każdego ostrza')],
  },
  {
    id: 'journeyman',
    name: t('Journeyman', 'Wędrowny kowal'),
    threshold: 1000,
    perks: [t('1.25 points for every 1 zł', '1,25 punktu za każdą złotówkę'), t('Free sharpening once a year', 'Darmowe ostrzenie raz w roku'), t('Early access to weekly drops', 'Wcześniejszy dostęp do cotygodniowych premier')],
  },
  {
    id: 'master',
    name: t('Master smith', 'Mistrz kowalski'),
    threshold: 3000,
    perks: [t('1.5 points for every 1 zł', '1,5 punktu za każdą złotówkę'), t('Free delivery on every order', 'Darmowa dostawa każdego zamówienia'), t('A visit to the forge, by invitation', 'Wizyta w kuźni, na zaproszenie')],
  },
];

export const REDEEM_STEP = 500;
export const POINT_VALUE = 5;
export const SUBSCRIPTION_DISCOUNT = 10;

export const subscribable = (() => {
  const ids = ['care-oil', 'sharpening'];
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

export function seedLoyalty(customer_id: string, now: number): LoyaltyAccount {
  if (customer_id !== 'c-anna' && customer_id !== 'c-marek') return { balance: 0, year_points: 0, history: [], vouchers: [] };
  const history = [
    { id: 'p-1', at: now - 300 * DAY, label: t('Welcome to KOVAN', 'Witamy w KOVAN'), points: 100 },
    { id: 'p-2', at: now - 210 * DAY, label: t('Order: chef knife 210', 'Zamówienie: nóż szefa 210'), points: 689, order_id: 'o-1004' },
    { id: 'p-3', at: now - 150 * DAY, label: t('Review with a photo', 'Opinia ze zdjęciem'), points: 50 },
    { id: 'p-4', at: now - 120 * DAY, label: t('Voucher for 25 zł', 'Bon na 25 zł'), points: -500 },
    { id: 'p-5', at: now - 60 * DAY, label: t('Order: carbon-steel pan', 'Zamówienie: patelnia ze stali węglowej'), points: 486, order_id: 'o-1003' },
    { id: 'p-6', at: now - 20 * DAY, label: t('A friend joined with your link', 'Znajomy dołączył z twojego linku'), points: 200 },
    { id: 'p-7', at: now - 4 * DAY, label: t('Order: splitting axe', 'Zamówienie: siekiera rozłupująca'), points: 911, order_id: 'o-1002' },
  ];
  const balance = history.reduce((sum, e) => sum + e.points, 0);
  return { balance, year_points: 2340, history: history.reverse(), vouchers: [] };
}

export function seedSubscriptions(customer_id: string, now: number): Subscription[] {
  if (customer_id !== 'c-anna') return [];
  const oil = variantOf('care-oil', 1);
  const small = variantOf('care-oil', 0);
  const sharp = variantOf('sharpening', 0);
  return [
    { id: 's-1', family_id: 'care-oil', product_id: oil.product_id, quantity: 1, interval_months: 3, next_at: now + 9 * DAY, unit_price: subPrice(oil.price), state: 'active', started_at: now - 200 * DAY },
    { id: 's-2', family_id: 'sharpening', product_id: sharp.product_id, quantity: 2, interval_months: 6, next_at: now + 41 * DAY, unit_price: subPrice(sharp.price), state: 'active', started_at: now - 150 * DAY },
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
  ];
}

export function seedAlertTargets(now: number): AlertTargets {
  return { price_targets: { 'axe-splitting': 65000 }, stock_since: { default: now - DAY } };
}

export const DAY_MS = DAY;
