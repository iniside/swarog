import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import { mailText } from './mailText';
import { session, useAccount } from './session';

/** Says after a registration that a mail was sent, on whichever page the customer lands. */
export function RegisteredNotice() {
  const text = useText(mailText);
  const { registered } = useAccount();
  // The live region is always there, so what appears in it is read out.
  return (
    <div aria-live="polite">
      {registered && (
        <Banner
          className="mb-6"
          tone="success"
          title={text.registeredTitle}
          action={
            <Button variant="ghost" size="sm" onClick={() => session.dismissRegistered()}>
              {text.dismiss}
            </Button>
          }
        >
          {text.registeredBody}
        </Banner>
      )}
    </div>
  );
}
