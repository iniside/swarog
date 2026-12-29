import { useAccount } from '../../api/account';
import type { Movement, Standing } from '../../api/contract/account';
import { mockControl } from '../../api/mock/control';
import { seedLoyalty, standingOf } from '../../api/mock/seed/account';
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
  state('account-subscriptions-empty', 'Subscriptions: none yet', 'Subskrypcje: brak', '/account/subscriptions', () => {
    signIn();
    mockControl.fault = 'empty';
  }),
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
