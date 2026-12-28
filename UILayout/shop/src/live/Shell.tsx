import { useEffect } from 'react';
import { Link, Outlet, useLocation } from 'react-router';
import { Logo } from '@kovan/ds/components/Brand';
import { Segmented } from '@kovan/ds/components/Choice';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { PageBoundary } from '../app/PageBoundary';
import { useI18n, useText } from '../i18n/core';
import { applySettings, useSettings } from '../state/settings';
import type { Mode } from '../state/settings';
import { HeaderAccount } from './account/HeaderAccount';
import { CompanyNotice, HeaderCompany } from './CompanyParts';
import { HeaderCart } from './HeaderCart';
import { HeaderWishes } from './HeaderWishes';
import { RegisteredNotice } from './account/RegisteredNotice';
import { liveText } from './text';
import { WishNotice } from './WishNotice';
import { useWishSync } from './wishes';

export function Shell() {
  const { t } = useI18n();
  const x = useText(liveText);
  const settings = useSettings();
  const { pathname } = useLocation();
  useEffect(() => applySettings(settings), [settings]);
  useWishSync();
  return (
    <ToastProvider dismissLabel={t.common.dismiss}>
      <a
        href="#main"
        className="focus-ring sr-only focus:not-sr-only"
        onClick={(event) => {
          // The app routes on the URL hash, so a plain in-page anchor would be read as a route.
          event.preventDefault();
          const main = document.getElementById('main');
          main?.setAttribute('tabindex', '-1');
          main?.focus();
        }}
      >
        {t.nav.skip}
      </a>
      <header className="border-b border-line">
        <div className="mx-auto flex w-full max-w-screen-2xl flex-wrap items-center gap-4 px-4 py-3">
          <Link to="/" aria-label={x.home} className="focus-ring inline-flex min-h-11 items-center rounded-sm text-text">
            <Logo label="KOVAN" className="text-text" />
          </Link>
          <nav aria-label={t.nav.main}>
            <Link to="/products" className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold hover:text-accent">
              {t.nav.all}
            </Link>
          </nav>
          <div className="ml-auto flex flex-wrap items-center gap-3">
            <HeaderCompany />
            <HeaderWishes />
            <HeaderCart />
            <HeaderAccount />
            <Segmented label={x.language} size="sm" value={settings.lang} onChange={(lang) => settings.set({ lang })} options={[{ value: 'pl', label: 'PL' }, { value: 'en', label: 'EN' }]} />
            <Segmented<Mode> label={x.theme} size="sm" value={settings.mode} onChange={(mode) => settings.set({ mode })} options={[{ value: 'dark', label: x.dark }, { value: 'light', label: x.light }]} />
          </div>
        </div>
      </header>
      <main id="main" className="mx-auto w-full max-w-screen-2xl px-4 py-8">
        <RegisteredNotice />
        <WishNotice />
        <CompanyNotice />
        {/* One key for every product address, one for the account and one for the checkout of a request: moving within any of them must not remount the page and drop focus. */}
        <PageBoundary key={pathname.startsWith('/product/') ? '/product' : pathname.startsWith('/account') ? '/account' : pathname.startsWith('/checkout/request/') ? '/checkout/request' : pathname}>
          <Outlet />
        </PageBoundary>
      </main>
    </ToastProvider>
  );
}
