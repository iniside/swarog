import { dropControl } from '../../api/browse';
import type { DropMode } from '../../api/browse';
import { mockControl } from '../../api/mock/control';
import type { Fault } from '../../api/mock/control';
import { families } from '../../api/mock/seed/catalog';
import { useSourceRefusal } from '../../features/browse/quickAdd';
import type { CartItem } from '../../state/cart';
import { useCart } from '../../state/cart';
import { useLists } from '../../state/lists';
import type { DemoState } from '../types';

const group = { en: 'Shop', pl: 'Sklep' };

const tongs = families.find((f) => f.id === 'fire-tongs')?.variants[0]?.product_id ?? 'fire-tongs';

function home(mode: DropMode, fault: Fault = 'none', recent: string[] = ['santoku-165', 'chef-210', 'pan-carbon']) {
  return () => {
    dropControl.mode = mode;
    mockControl.fault = fault;
    useLists.setState({ recent });
    useSourceRefusal.getState().refuse(undefined);
  };
}

function listing(view: 'grid' | 'list') {
  return () => {
    useLists.getState().setView(view);
  };
}

function cart(items: CartItem[], extra: { promo?: string; gift?: boolean; giftMessage?: string; giftCard?: string } = {}, refused?: string) {
  return () => {
    useCart.setState({ items, saved: [], promo: extra.promo, gift: extra.gift ?? false, giftMessage: extra.giftMessage, giftDate: undefined, giftCard: extra.giftCard });
    useSourceRefusal.getState().refuse(refused);
  };
}

const standard: CartItem[] = [
  { product_id: 'chef-210-oak-satin', quantity: 1 },
  { product_id: 'care-oil-50', quantity: 2 },
];

const s = (id: string, en: string, pl: string, path: string, setup?: () => void): DemoState => ({ id, group, label: { en, pl }, path, setup });

export const browseStates: DemoState[] = [
  s('home', 'Home', 'Strona główna', '/', home('live')),
  s('home-first-visit', 'Home, first visit', 'Strona główna, pierwsza wizyta', '/', home('live', 'none', [])),
  s('home-drop-sold-out', 'Home, drop sold out (waitlist)', 'Strona główna, partia wyprzedana (lista oczekujących)', '/', home('sold_out')),
  s('home-drop-upcoming', 'Home, drop not open yet', 'Strona główna, partia jeszcze zamknięta', '/', home('upcoming')),
  s('home-loading', 'Home, loading', 'Strona główna, ładowanie', '/', home('live', 'slow')),
  s('home-down', 'Home, backend down', 'Strona główna, backend nie odpowiada', '/', home('live', 'unavailable')),
  s('listing', 'Listing', 'Lista produktów', '/products', listing('grid')),
  s('listing-filtered', 'Listing, filtered', 'Lista produktów z filtrami', '/products?category=knives&max=50000&stock=1', listing('grid')),
  s('listing-list-view', 'Listing, list view', 'Lista produktów, widok listy', '/products', listing('list')),
  s('listing-empty', 'Listing, nothing matches', 'Lista produktów, brak wyników', '/products?category=pans&max=1000', listing('grid')),
  s('search-classic', 'Search, classic', 'Wyszukiwanie klasyczne', `/search?q=${encodeURIComponent('santoku')}`),
  s('search-agentic', 'Search, described in words', 'Wyszukiwanie opisowe', `/search?q=${encodeURIComponent('gift for my father under 400 zł who cooks a lot')}`),
  s('search-none', 'Search, no results', 'Wyszukiwanie bez wyników', `/search?q=${encodeURIComponent('titanium spork')}`),
  s('wishlist', 'Wishlist', 'Lista życzeń', '/wishlist', () => useLists.setState({ wishlist: ['chef-210', 'pan-carbon', 'hatchet', 'candle-holder'] })),
  s('wishlist-empty', 'Wishlist, empty', 'Lista życzeń, pusta', '/wishlist', () => useLists.setState({ wishlist: [] })),
  s('cart', 'Cart', 'Koszyk', '/cart', cart(standard)),
  s('cart-empty', 'Cart, empty', 'Koszyk, pusty', '/cart', cart([])),
  s('cart-gift', 'Cart, gift mode', 'Koszyk, tryb prezentu', '/cart', cart(standard, { gift: true, giftMessage: 'Dla taty, na długie niedzielne obiady. Wszystkiego najlepszego!' })),
  s('cart-promo', 'Cart, promo code and gift card', 'Koszyk, kod rabatowy i karta podarunkowa', '/cart', cart(standard, { promo: 'KUZNIA10', giftCard: 'KOVAN-GIFT-200' })),
  s('cart-free-shipping', 'Cart, one piece from free shipping', 'Koszyk, jeden przedmiot do darmowej dostawy', '/cart', cart([{ product_id: 'pan-carbon-24', quantity: 1 }])),
  s('cart-source-refused', 'Cart, partner piece refused', 'Koszyk, odmowa produktu partnera', '/cart', cart(standard, {}, tongs)),
];
