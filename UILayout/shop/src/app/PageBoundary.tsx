import { Component, type ReactNode } from 'react';
import { Banner } from '@kovan/ds/components/Feedback';
import { Button } from '@kovan/ds/components/Button';
import { useText } from '../i18n/core';

const text = {
  en: { title: 'This page stumbled', body: 'Something on this page failed to draw. The rest of the shop still works: try again, or pick another page.', retry: 'Try again' },
  pl: { title: 'Ta strona się potknęła', body: 'Coś na tej stronie nie mogło się narysować. Reszta sklepu działa: spróbuj ponownie albo wybierz inną stronę.', retry: 'Spróbuj ponownie' },
};

function Fallback({ onRetry }: { onRetry: () => void }) {
  const copy = useText(text);
  return (
    <div className="mx-auto max-w-2xl py-16">
      <h1 className="sr-only">{copy.title}</h1>
      <Banner tone="danger" title={copy.title} action={<Button variant="secondary" onClick={onRetry}>{copy.retry}</Button>}>
        {copy.body}
      </Banner>
    </div>
  );
}

/** Keeps the shell (demo bar, header, footer) alive when one page throws while rendering. */
export class PageBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  render() {
    if (this.state.failed) return <Fallback onRetry={() => this.setState({ failed: false })} />;
    return this.props.children;
  }
}
