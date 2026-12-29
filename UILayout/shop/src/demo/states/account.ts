import { useAccount } from '../../api/account';
import type { AccountRecord } from '../../api/account';
import type { Movement, Standing, Subscription } from '../../api/contract/account';
import { mockControl } from '../../api/mock/control';
import { seedAddresses, seedLoyalty, seedSavedCards, standingOf, subscribable } from '../../api/mock/seed/account';
import { families } from '../../api/mock/seed/catalog';
import { clock } from '../../state/clock';
import { useLists } from '../../state/lists';
import { DEMO_CUSTOMER_ID, useSession } from '../../state/session';
import type { DemoState } from '../types';

const group = { en: 'Account', pl: 'Konto' };
const signIn = () => useSession.getState().signIn();
const signOut = () => useSession.getState().signOut();

const setPoints = (change: Partial<Standing> = {}, last: Movement[] = []) => {
  const { standing, history } = seedLoyalty(DEMO_CUSTOMER_ID, clock.now());
  useAccount.getState().patch(DEMO_CUSTOMER_ID, () => ({ loyalty: { standing: standingOf({ ...standing, ...change }), history: [...last, ...history] } }));
};

/** The first subscription of the demo customer, changed. */
const setSubscription = (change: Partial<Subscription>) => {
  signIn();
  useAccount.getState().patch(DEMO_CUSTOMER_ID, ({ subscriptions: [first, ...rest] }) => ({ subscriptions: first ? [{ ...first, ...change }, ...rest] : rest }));
};

const SUBSCRIBE = `/subscribe/${subscribable[0]!.product_id}`;

const readyToSubscribe = (change: Partial<AccountRecord> = {}) => {
  signIn();
  const savedCards = seedSavedCards(DEMO_CUSTOMER_ID, clock.now()).filter((one) => one.state !== 'expired').slice(0, 1);
  useAccount.getState().patch(DEMO_CUSTOMER_ID, () => ({ savedCards, addresses: seedAddresses(DEMO_CUSTOMER_ID), ...change }));
};

const products = () => families.filter((f) => f.kind === 'product');

function watchSomething(withFired: boolean) {
  const all = products().flatMap((f) => f.variants.map((v) => ({ family: f, variant: v })));
  const scarce = [...all].sort((a, b) => a.variant.stock - b.variant.stock)[0];
  const inStock = all.find((x) => x.variant.stock > 3 && x.family.id !== scarce?.family.id);
  const lists = useLists.getState();
  const stockAlerts = [scarce?.variant.product_id, withFired ? inStock?.variant.product_id : undefined].filter((x): x is string => Boolean(x));
  useLists.setState({
    stockAlerts: withFired ? stockAlerts : stockAlerts.filter((pid) => all.find((x) => x.variant.product_id === pid)?.variant.stock === 0),
    priceAlerts: lists.priceAlerts.length ? lists.priceAlerts : ['axe-splitting'],
    waitlist: lists.waitlist.length ? lists.waitlist : products()
        .filter((f) => f.variants.every((v) => v.stock === 0))
        .map((f) => f.id)
        .slice(0, 1),
  });
}

const state = (id: string, en: string, pl: string, path: string, setup: () => void = signIn): DemoState => ({ id, group, label: { en, pl }, path, setup });

export const accountStates: DemoState[] = [
  state('account-signin', 'Sign in', 'Logowanie', '/signin', signOut),
  state('account-register', 'Create an account', 'Zakładanie konta', '/register', signOut),
  state('account-reset', 'Reset password', 'Reset hasła', '/reset', signOut),
  state('account-reset-sent', 'Reset: check your inbox', 'Reset: sprawdź skrzynkę', '/reset?step=sent', signOut),
  state('account-signed-out', 'Account while signed out', 'Konto bez logowania', '/account', signOut),
  state('account-overview', 'Account overview', 'Konto: przegląd', '/account'),
  state('account-profile', 'Profile', 'Profil', '/account/profile'),
  state('account-addresses', 'Addresses', 'Adresy', '/account/addresses'),
  state('account-notifications', 'Notification settings', 'Ustawienia powiadomień', '/account/notifications'),
  state('account-loyalty', 'Points: some to use, some waiting', 'Punkty: część do użycia, część czeka', '/account/loyalty', () => {
    signIn();
    setPoints();
  }),
  state('account-loyalty-near-tier', 'Points: 50 to the next level', 'Punkty: 50 do następnego poziomu', '/account/loyalty', () => {
    signIn();
    setPoints({ year_points: 2950 });
  }),
  state('account-loyalty-below-zero', 'Points: below zero', 'Punkty: poniżej zera', '/account/loyalty', () => {
    signIn();
    setPoints({ balance: -120 }, [{ id: 'p-9', at: new Date(clock.now()).toISOString(), kind: 'correction', points: -810 }]);
  }),
  state('account-loyalty-empty', 'Points: none yet', 'Punkty: jeszcze żadnych', '/account/loyalty', () => {
    signIn();
    mockControl.fault = 'empty';
  }),
  state('account-subscriptions', 'Subscriptions', 'Subskrypcje', '/account/subscriptions'),
  state('account-subscriptions-starting', 'Subscriptions: one is starting', 'Subskrypcje: jedna się uruchamia', '/account/subscriptions', () => setSubscription({ state: 'starting' })),
  state('account-subscriptions-charging', 'Subscriptions: the card is being charged', 'Subskrypcje: trwa opłata', '/account/subscriptions', () => setSubscription({ charging: true })),
  state('account-subscriptions-declined', 'Subscriptions: the card was declined', 'Subskrypcje: karta odrzucona', '/account/subscriptions', () => setSubscription({ obstacle: 'charge_declined' })),
  state('account-subscriptions-card', 'Subscriptions: the card cannot be charged', 'Subskrypcje: karta nieważna', '/account/subscriptions', () => setSubscription({ obstacle: 'method_unusable' })),
  state('account-subscriptions-sold-out', 'Subscriptions: the product is sold out', 'Subskrypcje: brak produktu', '/account/subscriptions', () => setSubscription({ obstacle: 'out_of_stock' })),
  state('account-subscriptions-skipped', 'Subscriptions: a delivery skipped', 'Subskrypcje: dostawa pominięta', '/account/subscriptions', () => setSubscription({ skip_next: true })),
  state('account-subscriptions-ended', 'Subscriptions: one has ended', 'Subskrypcje: jedna zakończona', '/account/subscriptions', () => setSubscription({ state: 'ended', take_up_until: clock.now() + 30 * 24 * 60 * 60 * 1000 })),
  state('account-subscriptions-empty', 'Subscriptions: none yet', 'Subskrypcje: brak', '/account/subscriptions', () => {
    signIn();
    mockControl.fault = 'empty';
  }),
  state('subscribe', 'Subscribing: ready to start', 'Subskrypcja: gotowa do startu', SUBSCRIBE, () => readyToSubscribe()),
  state('subscribe-signed-out', 'Subscribing while signed out', 'Subskrypcja bez logowania', SUBSCRIBE, signOut),
  state('subscribe-no-card', 'Subscribing: no saved card', 'Subskrypcja: brak zapisanej karty', SUBSCRIBE, () => readyToSubscribe({ savedCards: [] })),
  state('subscribe-no-address', 'Subscribing: no address', 'Subskrypcja: brak adresu', SUBSCRIBE, () => readyToSubscribe({ addresses: [] })),
  state('subscribe-price-changed', 'Subscribing: the price has changed', 'Subskrypcja: cena się zmieniła', `${SUBSCRIBE}?told=price_changed`, () => readyToSubscribe()),
  state('subscribe-unsure', 'Subscribing: no answer to the start', 'Subskrypcja: brak odpowiedzi', `${SUBSCRIBE}?told=unsure`, () => readyToSubscribe()),
  state('subscribe-not-offered', 'Subscribing: not offered', 'Subskrypcja: brak w ofercie', '/subscribe/chef-210-ash-forge'),
  state('account-payment-methods', 'Payment methods', 'Metody płatności', '/account/payment-methods'),
  state('account-payment-methods-empty', 'Payment methods: none yet', 'Metody płatności: brak', '/account/payment-methods', () => {
    signIn();
    mockControl.fault = 'empty';
  }),
  state('account-alerts', 'Alerts', 'Powiadomienia', '/account/alerts', () => {
    signIn();
    watchSomething(false);
  }),
  state('account-alerts-fired', 'Alerts: one fired', 'Powiadomienia: jedno zadziałało', '/account/alerts?fired=1', () => {
    signIn();
    watchSomething(true);
  }),
  state('account-gift-cards', 'Gift cards', 'Karty podarunkowe', '/account/gift-cards'),
];
