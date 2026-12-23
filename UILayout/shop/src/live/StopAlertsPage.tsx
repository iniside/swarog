/** Where the stop link of an alert mail leads. Opening it stops nothing: only the button does. */
import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useText } from '../i18n/core';
import { forgetMailLink, useMailLink } from './account/mailLink';
import { Go, MailPage, Outcome } from './account/MailPage';
import { mailText } from './account/mailText';
import { stopByLink } from './alerts';
import { alertText } from './alertText';

export function StopAlertsPage() {
  const link = useMailLink('stop-alerts');
  return <Stop key={link.turn} turn={link.turn} token={link.token} />;
}

function Stop({ token, turn }: { token?: string; turn: number }) {
  const x = useText(alertText);
  const mail = useText(mailText);
  const [outcome, setOutcome] = useState<'done' | 'dead'>();
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<number>();

  const stop = async () => {
    setBusy(true);
    setRefused(undefined);
    const status = await stopByLink(token!);
    setBusy(false);
    // The server says 404 to a wrong, an old and a dead token alike.
    if (status !== 204 && status !== 404) return setRefused(status);
    setOutcome(status === 204 ? 'done' : 'dead');
    forgetMailLink('stop-alerts', turn);
  };

  const onward = (
    <>
      <Go to="/account/alerts">{x.toAlerts}</Go>
      <Go to="/" quiet>
        {x.backToShop}
      </Go>
    </>
  );
  if (outcome) {
    return (
      <Outcome title={outcome === 'done' ? x.stoppedTitle : x.deadTitle} body={outcome === 'done' ? x.stoppedBody : x.deadBody}>
        {onward}
      </Outcome>
    );
  }
  if (!token) {
    return (
      <Outcome title={x.reopenTitle} body={x.reopenBody}>
        {onward}
      </Outcome>
    );
  }
  return (
    <MailPage title={x.stopTitle} lead={x.stopLead}>
      {refused !== undefined && (
        <div role="alert">
          <Banner tone="danger" title={x.stopFailed}>
            {refused === 429 ? mail.limitedBody : refused === 503 ? mail.busyBody : mail.failedBody}
          </Banner>
        </div>
      )}
      <Button className="w-fit" loading={busy} onClick={() => void stop()}>
        {x.stopButton}
      </Button>
    </MailPage>
  );
}
