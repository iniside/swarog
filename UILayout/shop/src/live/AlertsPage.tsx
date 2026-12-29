/** The customer's open alerts, under the account. */
import { Link } from 'react-router';
import { Panel } from '@kovan/ds/components/Account';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Price } from '@kovan/ds/components/Product';
import { Empty } from '../app/StateView';
import { useI18n, useText } from '../i18n/core';
import { percentOff } from '../lib/reduction';
import { useAccount } from './account/session';
import { TargetForm, useAlertPresses, useTarget, VerifyAddress } from './AlertParts';
import { useAlerts } from './alerts';
import type { Alert, AlertKind, MyAlerts } from './alerts';
import { alertText } from './alertText';
import type { LiveOption } from './catalog';
import { detailOf, nameOf, useNames } from './useNames';
import type { Named } from './useNames';

export function AlertsPage() {
  // Under the account's frame, which mounts anew for each user.
  const { userId } = useAccount();
  const x = useText(alertText);
  const { t } = useI18n();
  const alerts = useAlerts(userId);
  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{x.title}</h1>
        <p className="text-muted">{x.lead}</p>
      </div>
      {alerts.status === 'loading' && <Skeleton className="h-64 w-full" label={x.loading} />}
      {alerts.status === 'failed' && (
        <Banner tone="danger" title={x.loadFailedTitle} action={<Button variant="secondary" onClick={alerts.reload}>{t.state.retry}</Button>}>
          {x.loadFailed}
        </Banner>
      )}
      {alerts.status === 'absent' && <p className="text-muted">{x.absent}</p>}
      {alerts.status === 'ready' && <Lists user={userId} alerts={alerts} />}
    </>
  );
}

function Lists({ user, alerts }: { user: string; alerts: MyAlerts }) {
  const x = useText(alertText);
  const { t } = useI18n();
  const { named, failed, retry } = useNames(alerts.items.map((alert) => alert.productId));
  if (alerts.items.length === 0) {
    return (
      <Empty
        title={x.emptyTitle}
        body={x.emptyBody}
        action={
          <Link to="/products" className={buttonClass({ variant: 'primary', size: 'md', className: 'focus-ring' })}>
            {x.toShop}
          </Link>
        }
      />
    );
  }
  const panel = (kind: AlertKind, title: string, lead: string, none: string) => {
    const rows = alerts.items.filter((alert) => alert.kind === kind);
    return (
      <Panel title={title}>
        <p className="type-small text-muted">{lead}</p>
        {rows.length === 0 ? (
          <p className="text-muted">{none}</p>
        ) : (
          <ul className="flex flex-col gap-4">
            {rows.map((alert) => (
              <Row key={alert.id} alert={alert} named={named[alert.productId]} alerts={alerts} />
            ))}
          </ul>
        )}
      </Panel>
    );
  };
  return (
    <div className="flex flex-col gap-6">
      <VerifyAddress user={user} />
      {failed && (
        <Banner tone="danger" title={x.loadFailedTitle} action={<Button variant="secondary" onClick={retry}>{t.state.retry}</Button>}>
          {x.loadFailed}
        </Banner>
      )}
      {panel('stock', x.stockTitle, x.stockLead, x.stockNone)}
      {panel('price', x.priceTitle, x.priceLead, x.priceNone)}
    </div>
  );
}

function Row({ alert, named, alerts }: { alert: Alert; named?: Named; alerts: MyAlerts }) {
  const x = useText(alertText);
  const { t, lang, moneyIn } = useI18n();
  const name = nameOf(named, lang) || x.unnamed;
  const detail = detailOf(named, lang);
  const variant = named?.variant;
  const presses = useAlertPresses(alerts, name);
  const off = variant && percentOff(variant.price, variant.lowestPrice);
  return (
    <li className="flex flex-col gap-3 border-t-hairline border-line pt-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-1">
          <Link to={`/product/${encodeURIComponent(alert.productId)}`} className="focus-ring rounded-sm type-title hover:text-accent">
            {name}
          </Link>
          {detail && <span className="type-small text-muted">{detail}</span>}
          {named && !variant && <span className="type-small text-muted">{x.offSale}</span>}
        </div>
        <Button variant="ghost" size="sm" loading={presses.busy} aria-label={x.removeLabel(detail ? `${name}, ${detail}` : name)} onClick={() => void presses.stop(alert.id)}>
          {x.remove}
        </Button>
      </div>
      {alert.kind === 'price' && (
        <>
          {variant && (
            <div className="flex flex-col">
              <span className="type-caption text-muted">{x.priceNow}</span>
              <Price
                amount={moneyIn(variant.price, variant.currency)}
                reduction={off === undefined ? undefined : { lowest: moneyIn(variant.lowestPrice!, variant.currency), label: t.product.lowestBefore, current: t.product.priceNow }}
              />
            </div>
          )}
          {(alert.target ?? alert.price) !== undefined && alert.currency && (
            <p className="type-small text-muted">{alert.target !== undefined ? x.waitingFor(moneyIn(alert.target, alert.currency)) : x.waitingBelow(moneyIn(alert.price!, alert.currency))}</p>
          )}
          {variant && variant.available <= 0 && <p className="type-small text-muted">{x.priceWaitsForStock}</p>}
          {variant && alerts.canAsk && <RowTarget key={alert.id} alert={alert} variant={variant} name={detail ? `${name}, ${detail}` : name} presses={presses} />}
        </>
      )}
    </li>
  );
}

function RowTarget({ alert, variant, name, presses }: { alert: Alert; variant: LiveOption; name: string; presses: ReturnType<typeof useAlertPresses> }) {
  const x = useText(alertText);
  const field = useTarget({ price: variant.price, currency: variant.currency, target: alert.target });
  const save = () => {
    const target = field.read();
    if (target !== null) void presses.ask(alert.productId, 'price', target);
  };
  return <TargetForm field={field} label={x.targetLabel(name, variant.currency)} open busy={presses.busy} onSubmit={save} />;
}
