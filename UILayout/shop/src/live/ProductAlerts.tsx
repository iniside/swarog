/** The stock and price alerts of the chosen variant, on the product page. */
import { Bell, BellRing } from 'lucide-react';
import { Link, useLocation } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Switch } from '@kovan/ds/components/Choice';
import { useI18n, useText } from '../i18n/core';
import { useAccount } from './account/session';
import { useAlertPresses, useTarget, TargetForm, VerifyAddress } from './AlertParts';
import { useAlerts } from './alerts';
import type { Alert, MyAlerts } from './alerts';
import { alertText } from './alertText';
import type { LiveVariant } from './catalog';

interface Props {
  variant: LiveVariant;
  name: string;
}

export function ProductAlerts(props: Props) {
  const { status, userId } = useAccount();
  if (status === 'signedOut') return <SignInToAsk soldOut={props.variant.available <= 0} />;
  // What one user asked for is never drawn for the next.
  return status === 'signedIn' ? <Mine key={userId} user={userId} {...props} /> : null;
}

/** An alert needs a session, and none is made for it: the way there leads back here. */
function SignInToAsk({ soldOut }: { soldOut: boolean }) {
  const x = useText(alertText);
  const { pathname, search } = useLocation();
  const link = (label: string) => (
    <Link to="/signin" state={{ from: pathname + search }} className={buttonClass({ variant: 'secondary', size: 'md', className: 'focus-ring w-fit' })}>
      <Bell aria-hidden="true" className="size-5" />
      {label}
    </Link>
  );
  return (
    <div className="flex flex-col gap-2">
      {soldOut && link(x.signInStock)}
      {link(x.signInPrice)}
    </div>
  );
}

function Mine({ user, variant, name }: Props & { user: string }) {
  const x = useText(alertText);
  const { t } = useI18n();
  const alerts = useAlerts(user);
  if (alerts.status === 'loading' || alerts.status === 'absent') return null;
  if (alerts.status === 'failed') {
    return (
      <div className="flex flex-wrap items-center gap-2">
        <p className="type-small text-muted">{x.loadFailedTitle}</p>
        <Button variant="ghost" size="sm" onClick={alerts.reload}>
          {t.state.retry}
        </Button>
      </div>
    );
  }
  const open = (kind: Alert['kind']) => alerts.items.find((alert) => alert.kind === kind && alert.productId.toLowerCase() === variant.id.toLowerCase());
  const stock = open('stock');
  const price = open('price');
  const asksStock = stock !== undefined || (alerts.canAsk && variant.available <= 0);
  const asksPrice = price !== undefined || alerts.canAsk;
  if (!asksStock && !asksPrice) return null;
  return (
    <div className="flex flex-col gap-4">
      {asksStock && <Stock key={variant.id} alerts={alerts} open={stock} variant={variant} name={name} />}
      {asksPrice && <Price key={`price-${variant.id}`} alerts={alerts} open={price} variant={variant} name={name} />}
      {(stock || price) && (
        <>
          <VerifyAddress user={user} />
          <Link to="/account/alerts" className="focus-ring inline-flex min-h-11 w-fit items-center rounded-sm type-small font-semibold underline hover:text-accent">
            {x.seeAll}
          </Link>
        </>
      )}
    </div>
  );
}

type Part = Props & { alerts: MyAlerts; open?: Alert };

function Stock({ alerts, open, variant, name }: Part) {
  const x = useText(alertText);
  const presses = useAlertPresses(alerts, name);
  const toggle = () => void (open ? presses.stop(open.id) : presses.ask(variant.id, 'stock'));
  return (
    <div className="flex flex-col items-start gap-2 rounded-skin border-skin border-line p-4">
      <Button
        variant={open ? 'secondary' : 'primary'}
        aria-pressed={open !== undefined}
        loading={presses.busy}
        onClick={toggle}
        iconStart={open ? <BellRing aria-hidden="true" className="size-5" /> : <Bell aria-hidden="true" className="size-5" />}
      >
        {open ? x.stockAlertOn : x.stockAlert}
      </Button>
      {open && (
        <button type="button" className="focus-ring min-h-11 rounded-sm type-small text-muted underline hover:text-text" disabled={presses.busy} onClick={toggle}>
          {x.stockAlertOff}
        </button>
      )}
    </div>
  );
}

function Price({ alerts, open, variant, name }: Part) {
  const x = useText(alertText);
  const { moneyIn } = useI18n();
  const presses = useAlertPresses(alerts, name);
  const field = useTarget({ price: variant.price, currency: variant.currency, target: open?.target });
  const ask = () => {
    const target = field.read();
    if (target !== null) void presses.ask(variant.id, 'price', target);
  };
  const toggle = () => {
    if (!open) return ask();
    field.clear();
    void presses.stop(open.id);
  };
  const money = (minor: number) => moneyIn(minor, open?.currency ?? variant.currency);
  return (
    <div className="flex flex-col gap-2">
      <Switch label={open ? x.priceAlertOn : x.priceAlert} hint={x.priceAlertHint} checked={open !== undefined} disabled={presses.busy} onChange={toggle} />
      {variant.available <= 0 && <p className="type-small text-muted">{x.priceWaitsForStock}</p>}
      {(alerts.canAsk || open) && (
        <>
          {open && (open.target !== undefined || open.price !== undefined) && (
            <p className="type-small text-muted">{open.target !== undefined ? x.waitingFor(money(open.target)) : x.waitingBelow(money(open.price!))}</p>
          )}
          {alerts.canAsk && <TargetForm field={field} label={x.target(variant.currency)} hint={x.targetHint} open={open !== undefined} busy={presses.busy} onSubmit={ask} />}
        </>
      )}
    </div>
  );
}
