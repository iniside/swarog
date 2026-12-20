import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Link, NavLink, useLocation, useNavigate } from 'react-router';
import { motion, useReducedMotion } from 'motion/react';
import { Logo } from '@kovan/ds/components/Brand';
import { SearchField } from '@kovan/ds/components/Field';
import { CountDot, Header, MegaMenu, NavList, navIconClass, navLinkClass } from '@kovan/ds/components/Navigation';
import type { LinkRender, NavGroup } from '@kovan/ds/components/Navigation';
import { Drawer } from '@kovan/ds/components/Overlay';
import { ImageSlot } from '@kovan/ds/components/Product';
import { Icon } from '@kovan/ds/icons';
import { minPrice } from '../../api/catalog';
import { categories, families } from '../../api/mock/seed/catalog';
import { ChatLauncher } from '../../features/agent/slots';
import { useT, useText } from '../../i18n';
import { navText } from '../../i18n/nav';
import { useCart } from '../../state/cart';
import { useLists } from '../../state/lists';
import { useSession } from '../../state/session';

export const routerLink: LinkRender = (to, children, className, options) => (
  <Link to={to} className={className} aria-current={options?.current ? 'page' : undefined} aria-label={options?.label} onClick={options?.onClick}>
    {children}
  </Link>
);

const FEATURED = 'chef-210';
const CONFIGURE = `/product/${FEATURED}/configure`;

function SearchForm({ autoFocus, className }: { autoFocus?: boolean; className?: string }) {
  const { t } = useT();
  const navigate = useNavigate();
  const remember = useLists((s) => s.rememberSearch);
  const [query, setQuery] = useState('');
  const words = query.trim().split(/\s+/).filter(Boolean).length;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const q = query.trim();
    if (!q) return;
    remember(q);
    navigate(`/search?q=${encodeURIComponent(q)}`);
  };
  return (
    <form role="search" onSubmit={submit} className={className}>
      <SearchField
        label={t.nav.search}
        placeholder={t.nav.searchHint}
        value={query}
        autoFocus={autoFocus}
        onChange={(event) => setQuery(event.target.value)}
        intent={words >= 3}
      />
    </form>
  );
}

function useBump(value: number) {
  const [bump, setBump] = useState(0);
  const previous = useRef(value);
  useEffect(() => {
    if (previous.current === value) return;
    previous.current = value;
    setBump((b) => b + 1);
  }, [value]);
  return bump;
}

export function ShopHeader() {
  const { t, pick, money, unit, b2b } = useT();
  const x = useText(navText);
  const { pathname, search } = useLocation();
  const reduce = useReducedMotion();
  const cartCount = useCart((s) => s.items.reduce((n, i) => n + i.quantity, 0));
  const wish = useLists((s) => s.wishlist.length);
  const compare = useLists((s) => s.compare.length);
  const customer = useSession((s) => s.customer);
  const [mega, setMega] = useState(false);
  const [drawer, setDrawer] = useState(false);
  const [searching, setSearching] = useState(false);
  const bump = useBump(cartCount);

  useEffect(() => {
    setMega(false);
    setDrawer(false);
    setSearching(false);
  }, [pathname, search]);

  const featured = families.find((f) => f.id === FEATURED) ?? families[0];
  const shopActive = pathname.startsWith('/products') || pathname.startsWith('/product/');
  const firstName = customer?.name.split(' ')[0];
  const accountTo = customer ? '/account' : '/signin';
  const accountLabel = firstName ?? x.signIn;
  const nav = ({ isActive }: { isActive: boolean }) => navLinkClass(isActive);
  const is = (to: string) => pathname === to;

  const b2bLinks = [
    { to: '/b2b', label: x.b2b.home },
    { to: '/b2b/bulk', label: x.b2b.bulk },
    { to: '/b2b/catalogue', label: x.b2b.catalogue },
    { to: '/b2b/invoices', label: x.b2b.invoices },
    { to: '/b2b/approvals', label: x.b2b.approvals },
  ];

  const groups: NavGroup[] = [
    {
      title: x.groups.shop,
      links: [
        { to: '/products', label: t.nav.all, current: pathname === '/products' && !search },
        ...categories.map((c) => ({ to: `/products?category=${c.id}`, label: pick(c.name), current: search === `?category=${c.id}` })),
      ],
    },
    {
      title: x.groups.discover,
      links: [
        { to: '/care', label: x.care, current: is('/care') },
        { to: '/about', label: x.about, current: is('/about') },
        { to: CONFIGURE, label: x.configure, current: is(CONFIGURE) },
        { to: '/compare', label: compare > 0 ? `${x.compare} (${compare})` : x.compare, current: is('/compare') },
        { to: '/wishlist', label: wish > 0 ? `${x.wishlist} (${wish})` : x.wishlist, current: is('/wishlist') },
      ],
    },
    {
      title: x.groups.business,
      links: b2b ? b2bLinks.map((l) => ({ ...l, current: is(l.to) })) : [{ to: '/b2b', label: x.business, current: is('/b2b') }],
    },
    {
      title: x.groups.you,
      links: [
        { to: accountTo, label: customer ? x.accountFor(customer.name) : x.signIn, current: is(accountTo) },
        { to: '/account/orders', label: x.orders, current: is('/account/orders') },
        { to: '/cart', label: cartCount > 0 ? `${x.cart} (${cartCount})` : x.cart, current: is('/cart') },
      ],
    },
  ];

  const secondary = b2b ? (
    <nav aria-label={x.b2bLabel} className="flex items-center gap-1">
      <span className="flex items-center gap-2 pr-3 type-caption font-semibold uppercase text-muted">
        <Icon name="company" size="sm" />
        {x.b2bLabel}
      </span>
      {b2bLinks.map((l) => (
        <NavLink key={l.to} to={l.to} end className={nav}>
          {l.label}
        </NavLink>
      ))}
    </nav>
  ) : undefined;

  const below = searching ? (
    <div className="border-t border-line px-4 py-3 lg:hidden">
      <SearchForm autoFocus />
    </div>
  ) : undefined;

  return (
    <>
      <Header label={x.header} secondary={secondary} below={below}>
        <button type="button" aria-label={x.menuOpen} aria-expanded={drawer} onClick={() => setDrawer(true)} className={navIconClass() + ' lg:hidden'}>
          <Icon name="menu" />
        </button>
        <Link to="/" aria-label={x.home} className="focus-ring flex min-h-11 items-center rounded-sm text-text">
          <Logo label="KOVAN" className="text-text" />
        </Link>
        <nav aria-label={t.nav.main} className="hidden items-center gap-1 lg:flex">
          <MegaMenu
            open={mega}
            onOpenChange={setMega}
            trigger={<span className={shopActive ? 'text-accent' : undefined}>{x.shop}</span>}
            label={x.megaLabel}
            categories={categories.map((c) => ({
              to: `/products?category=${c.id}`,
              name: pick(c.name),
              blurb: pick(c.blurb),
              media: <ImageSlot shape={c.shape} ratio="square" alt="" />,
            }))}
            featured={{
              to: `/product/${featured.id}`,
              eyebrow: x.featuredEyebrow,
              name: pick(featured.name),
              tagline: pick(featured.tagline),
              price: x.from(money(unit(minPrice(featured)))),
              media: <ImageSlot shape={featured.shape} ratio="wide" alt="" lit />,
            }}
            linksTitle={x.discover}
            links={[
              { to: '/care', label: x.care, hint: x.careHint },
              { to: '/about', label: x.about, hint: x.aboutHint },
              { to: CONFIGURE, label: x.configure, hint: x.configureHint },
            ]}
            allLink={{ to: '/products', label: x.allProducts }}
            link={routerLink}
          />
          <NavLink to="/care" className={nav}>
            {x.care}
          </NavLink>
          <NavLink to="/about" className={nav}>
            {x.about}
          </NavLink>
          <NavLink to="/b2b" className={nav}>
            {x.business}
          </NavLink>
        </nav>
        <SearchForm className="hidden max-w-xl flex-1 lg:ml-auto lg:block" />
        <div className="ml-auto flex items-center gap-1 lg:ml-0">
          <button
            type="button"
            aria-label={searching ? x.searchClose : x.searchOpen}
            aria-expanded={searching}
            onClick={() => setSearching((s) => !s)}
            className={navIconClass(searching) + ' lg:hidden'}
          >
            <Icon name={searching ? 'close' : 'search'} />
          </button>
          <Link to="/wishlist" aria-current={is('/wishlist') ? 'page' : undefined} className={navIconClass(is('/wishlist')) + ' hidden lg:flex'}>
            <Icon name="heart" />
            <span className="sr-only">{x.wishlist}</span>
            <CountDot count={wish} label={x.wishCount(wish)} />
          </Link>
          {compare > 0 ? (
            <Link to="/compare" aria-current={is('/compare') ? 'page' : undefined} className={navIconClass(is('/compare')) + ' hidden lg:flex'}>
              <Icon name="compare" />
              <span className="sr-only">{x.compare}</span>
              <CountDot count={compare} label={x.compareCount(compare)} />
            </Link>
          ) : null}
          <ChatLauncher />
          <Link to={accountTo} aria-current={pathname.startsWith('/account') || is('/signin') ? 'page' : undefined} className={navIconClass(pathname.startsWith('/account')) + ' hidden lg:flex'}>
            <Icon name="user" />
            <span className="max-w-32 truncate">{accountLabel}</span>
          </Link>
          <Link to="/cart" aria-current={is('/cart') ? 'page' : undefined} className={navIconClass(is('/cart'))}>
            <motion.span
              key={bump}
              className="flex"
              initial={reduce || bump === 0 ? false : { scale: 0.6, y: -6 }}
              animate={{ scale: 1, y: 0 }}
              transition={{ type: 'spring', stiffness: 520, damping: 13 }}
            >
              <Icon name="cart" />
            </motion.span>
            <span className="sr-only xl:not-sr-only">{x.cart}</span>
            <span className="sr-only" aria-live="polite">
              {cartCount > 0 ? x.cartCount(cartCount) : ''}
            </span>
            <CountDot count={cartCount} label="" />
          </Link>
        </div>
      </Header>
      <Drawer open={drawer} onClose={() => setDrawer(false)} title={x.menuTitle} closeLabel={x.menuClose} side="left">
        <div className="flex flex-col gap-6">
          {groups.map((g) => (
            <NavList key={g.title} group={g} link={routerLink} onNavigate={() => setDrawer(false)} />
          ))}
        </div>
      </Drawer>
    </>
  );
}
