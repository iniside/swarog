/** Whether the approval counts for what is being ordered, and the way on when it does not. */
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../i18n/core';
import { requestPage } from './approvals';
import { approvalText } from './approvalText';
import { APPROVAL_OTHER_DELIVERY, APPROVAL_OTHER_LINES, APPROVAL_UNSUPPORTED, APPROVAL_USED, COMPANY_OVER_LIMIT } from './companyPrices';
import { companyText } from './companyText';
import { useRequestOrder } from './requestOrder';
import type { Pricing } from './useCartPricing';

/** The words for a fixed word of `api/store` about an approval, if it is one. */
export function useApprovalReason() {
  const { order } = useText(approvalText);
  return (word: string | undefined) => Object.entries(order.reasons).find(([name]) => name === word)?.[1];
}

export function RequestNotice({ pricing, refocus }: { pricing: Pricing; refocus: () => void }) {
  const x = useText(approvalText);
  const y = useText(companyText);
  const { moneyIn } = useI18n();
  const reasonOf = useApprovalReason();
  const request = useRequestOrder()!;
  const { approval, obstacle } = pricing;
  const link = buttonClass({ variant: 'secondary', size: 'sm' });
  const back = (
    <Link to={requestPage(request.companyId, request.id)} className={link}>
      {x.order.toRequest}
    </Link>
  );
  if (!approval || approval.fits) {
    return (
      <Banner tone="info" title={x.order.title} action={back}>
        {x.order.body}
      </Banner>
    );
  }
  const { reason, orderId } = approval;
  const pressed = (run: () => void) => () => {
    refocus();
    run();
  };
  const over = obstacle?.reason === COMPANY_OVER_LIMIT && reason !== APPROVAL_USED && reason !== APPROVAL_UNSUPPORTED;
  return (
    <Banner
      tone="warning"
      title={reason === APPROVAL_UNSUPPORTED ? x.order.notNow : x.order.dropped}
      action={
        <div className="flex flex-wrap gap-2">
          {reason === APPROVAL_USED && orderId !== undefined && (
            <Link to={`/orders/${encodeURIComponent(orderId)}`} className={link}>
              {x.toOrder}
            </Link>
          )}
          {(reason === APPROVAL_OTHER_LINES || reason === APPROVAL_OTHER_DELIVERY) && (
            <Button variant="secondary" size="sm" onClick={pressed(request.restore)}>
              {x.order.restore}
            </Button>
          )}
          {reason === APPROVAL_UNSUPPORTED && (
            <Button variant="secondary" size="sm" onClick={pressed(pricing.again)}>
              {y.checkAgain}
            </Button>
          )}
          {back}
        </div>
      }
    >
      {[reasonOf(reason) ?? x.order.otherReason, over && obstacle.limit && y.limitIs(moneyIn(obstacle.limit.amount, obstacle.limit.currency)), over && x.order.askAnew].filter(Boolean).join(' ')}
    </Banner>
  );
}
