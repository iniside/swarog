import { useText } from '../../i18n';
import { LibSection } from './kit';
import { flowText } from './text/flow';
import { CheckoutSpecimens } from './flow/CheckoutSpecimens';
import { OrderSpecimens } from './flow/OrderSpecimens';
import { AccountSpecimens } from './flow/AccountSpecimens';
import { BusinessSpecimens } from './flow/BusinessSpecimens';
import { ContentSpecimens } from './flow/ContentSpecimens';

export function FlowSection() {
  const t = useText(flowText).business;
  return (
    <>
      <CheckoutSpecimens />
      <OrderSpecimens />
      <AccountSpecimens />
      <LibSection id="business" title={t.title} lead={`${t.lead} ${t.proposedNote}`}>
        <BusinessSpecimens />
        <ContentSpecimens />
      </LibSection>
    </>
  );
}

export const flowNav: { id: string; en: string; pl: string }[] = (['checkout', 'orders', 'account', 'business'] as const).map((id) => ({
  id,
  en: flowText.en.nav[id],
  pl: flowText.pl.nav[id],
}));
