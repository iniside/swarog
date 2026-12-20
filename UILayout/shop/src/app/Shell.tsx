import { useEffect } from 'react';
import { Outlet, useLocation } from 'react-router';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { ChatPanel } from '../features/agent/slots';
import { HoodHost } from '../features/hood/HoodHost';
import { useT } from '../i18n';
import { applySettings, useSettings } from '../state/settings';
import { PageBoundary } from './PageBoundary';
import { DemoBarContainer } from './shell/DemoBarContainer';
import { MobileBar } from './shell/MobileBar';
import { RouteEffects } from './shell/RouteEffects';
import { ShopFooter } from './shell/ShopFooter';
import { ShopHeader } from './shell/ShopHeader';

export function Shell() {
  const { t } = useT();
  const settings = useSettings();
  const location = useLocation();
  useEffect(() => applySettings(settings), [settings]);
  return (
    <ToastProvider dismissLabel={t.common.dismiss}>
      <RouteEffects />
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
      <DemoBarContainer />
      <div className="flex flex-col lg:flex-row">
        <div className="flex min-w-0 flex-1 flex-col">
          <ShopHeader />
          <main id="main" className="mx-auto w-full max-w-screen-2xl flex-1 px-4 py-8">
            <PageBoundary key={`${location.pathname}:${String((location.state as { reload?: number } | null)?.reload ?? '')}`}>
              <Outlet key={String((location.state as { reload?: number } | null)?.reload ?? '')} />
            </PageBoundary>
          </main>
          <ShopFooter />
        </div>
        <HoodHost />
      </div>
      <MobileBar />
      <ChatPanel />
    </ToastProvider>
  );
}
