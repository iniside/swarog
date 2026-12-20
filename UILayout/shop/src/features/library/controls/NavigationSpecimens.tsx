import { useState } from 'react';
import { Link } from 'react-router';
import { CountDot, Footer, Header, MegaMenu, NavList, navIconClass, navLinkClass } from '@kovan/ds/components/Navigation';
import type { LinkRender, NavGroup } from '@kovan/ds/components/Navigation';
import { ImageSlot } from '@kovan/ds/components/Product';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { controlsText } from '../text/controls';

const link: LinkRender = (to, children, className, options) => (
  <Link to={to} className={className} aria-current={options?.current ? 'page' : undefined} aria-label={options?.label} onClick={options?.onClick}>
    {children}
  </Link>
);

export function NavigationSection() {
  const x = useText(controlsText);
  const n = x.n;
  const { money } = useT();
  const [mega, setMega] = useState(false);

  const help: NavGroup = {
    title: n.groupTitle,
    links: [
      { to: '/faq', label: n.links.delivery },
      { to: '/account/orders', label: n.links.returns },
      { to: '/care', label: n.links.care },
      { to: '/library', label: x.n.library, current: true },
      { to: '/contact', label: n.links.contact },
    ],
  };
  const columns: NavGroup[] = [
    {
      title: n.groupShop,
      links: [
        { to: '/products?category=knives', label: n.mega.knives.name },
        { to: '/products?category=pans', label: n.mega.pans.name },
        { to: '/products?category=outdoor', label: n.mega.outdoor.name },
      ],
    },
    { title: n.groupAbout, links: [{ to: '/about', label: n.about }, { to: '/faq', label: n.faq }, { to: '/library', label: n.library }] },
    { title: n.groupTitle, links: help.links.filter((l) => !l.current) },
  ];

  return (
    <LibSection id="navigation" title={n.title} lead={n.lead}>
      <Specimen name={n.navLink} note={n.navLinkNote}>
        <StateRow label={`navLinkClass: ${n.current} / ${n.other}`}>
          <Link to="/library" aria-current="page" className={navLinkClass(true)}>
            {n.library}
          </Link>
          <Link to="/products" className={navLinkClass(false)}>
            {n.shop}
          </Link>
        </StateRow>
        <StateRow label={`navIconClass: ${n.current} / ${n.other}`}>
          <Link to="/library" aria-current="page" aria-label={n.library} className={navIconClass(true)}>
            <Icon name="home" aria-hidden="true" />
          </Link>
          <Link to="/account" aria-label={n.account} className={navIconClass(false)}>
            <Icon name="user" aria-hidden="true" />
          </Link>
        </StateRow>
      </Specimen>
      <Specimen name="CountDot" note={n.countDotNote}>
        <StateRow label="3 / 120">
          <Link to="/cart" aria-label={n.cart} className={navIconClass(false)}>
            <Icon name="cart" aria-hidden="true" />
            <CountDot count={3} label={n.items(3)} />
          </Link>
          <Link to="/cart" aria-label={n.cart} className={navIconClass(false)}>
            <Icon name="cart" aria-hidden="true" />
            <CountDot count={120} label={n.items(120)} />
          </Link>
        </StateRow>
        <StateRow label={n.zero}>
          <Link to="/wishlist" aria-label={n.wishlist} className={navIconClass(false)}>
            <Icon name="heart" aria-hidden="true" />
            <CountDot count={0} label={n.items(0)} />
          </Link>
        </StateRow>
      </Specimen>
      <Specimen name={n.header} note={n.headerNote}>
        <div className="max-h-128 overflow-y-auto rounded-skin border-hairline border-line">
          <Header label={n.headerLabel}>
            <span className="type-title font-semibold text-text">KOVAN</span>
            <MegaMenu
              open={mega}
              onOpenChange={setMega}
              trigger={n.shop}
              label={n.megaLabel}
              categories={[
                { to: '/products?category=knives', name: n.mega.knives.name, blurb: n.mega.knives.blurb, media: <ImageSlot shape="knife" alt="" /> },
                { to: '/products?category=pans', name: n.mega.pans.name, blurb: n.mega.pans.blurb, media: <ImageSlot shape="pan" alt="" /> },
                { to: '/products?category=outdoor', name: n.mega.outdoor.name, blurb: n.mega.outdoor.blurb, media: <ImageSlot shape="axe" alt="" /> },
              ]}
              featured={{
                to: '/product/santoku-165',
                eyebrow: n.mega.featuredEyebrow,
                name: n.mega.featuredName,
                tagline: n.mega.featuredTagline,
                price: money(31900),
                media: <ImageSlot shape="knife" ratio="wide" lit alt="" />,
              }}
              linksTitle={n.mega.linksTitle}
              links={[
                { to: '/product/sharpening', label: n.mega.sharpening, hint: n.mega.sharpeningHint },
                { to: '/care', label: n.mega.care, hint: n.mega.careHint },
              ]}
              allLink={{ to: '/products', label: n.mega.all }}
              link={link}
            />
            <span className="ml-auto flex items-center gap-1">
              <Link to="/account" aria-label={n.account} className={navIconClass(false)}>
                <Icon name="user" aria-hidden="true" />
              </Link>
              <Link to="/cart" aria-label={n.cart} className={navIconClass(false)}>
                <Icon name="cart" aria-hidden="true" />
                <CountDot count={2} label={n.items(2)} />
              </Link>
            </span>
          </Header>
          <div className="grid min-h-96 gap-4 p-6">
            <p className="type-body text-muted">{n.filler}</p>
            <p className="type-body text-muted">{n.footerNoteText}</p>
          </div>
        </div>
      </Specimen>
      <Specimen name="NavList" note={n.navListNote}>
        <div className="max-w-xs">
          <NavList group={help} link={link} />
        </div>
      </Specimen>
      <Specimen name="Footer" note={n.footerNote}>
        <div className="overflow-hidden rounded-skin border-hairline border-line">
          <Footer
            brand={<span className="type-heading text-text">KOVAN</span>}
            note={n.footerNoteText}
            columns={columns}
            link={link}
            bottom={
              <>
                <span>{n.bottom}</span>
                <span>2026</span>
              </>
            }
          />
        </div>
      </Specimen>
      <Specimen name="MobileNav" note={n.mobileNavNote}>
        <ul className="grid max-w-lg grid-cols-4 rounded-skin border-hairline border-line bg-surface">
          {[
            { to: '/', label: n.shop, icon: 'home' as const, current: true },
            { to: '/wishlist', label: n.wishlist, icon: 'heart' as const, current: false },
            { to: '/cart', label: n.cart, icon: 'cart' as const, current: false, count: 2 },
            { to: '/account', label: n.account, icon: 'user' as const, current: false },
          ].map((item) => (
            <li key={item.to}>
              <Link to={item.to} aria-current={item.current ? 'page' : undefined} className={navIconClass(item.current)}>
                <span className="relative flex flex-col items-center gap-1">
                  <Icon name={item.icon} aria-hidden="true" />
                  <span className="type-caption">{item.label}</span>
                  {item.count ? <CountDot count={item.count} label={n.items(item.count)} /> : null}
                </span>
              </Link>
            </li>
          ))}
        </ul>
      </Specimen>
    </LibSection>
  );
}
