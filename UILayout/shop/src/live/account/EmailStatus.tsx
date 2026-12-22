import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Badge } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import { mailText } from './mailText';
import type { MailText } from './mailText';
import { session } from './session';

function answerText(text: MailText, status: number): string {
  if (status === 202) return text.verificationSent;
  if (status === 409) return text.verificationAlready;
  if (status === 429) return text.verificationLimited;
  if (status === 400) return text.verificationImpossible;
  if (status === 401) return text.sessionRefused;
  if (status === 403) return text.verificationAgent;
  return status === 503 ? text.busyBody : text.failedBody;
}

/** Whether the saved contact email is verified, and the mail that does it. `reread` asks the server again. */
export function EmailStatus({ email, verified, reread }: { email: string; verified: boolean; reread: () => void }) {
  const text = useText(mailText);
  const [busy, setBusy] = useState(false);
  const [answer, setAnswer] = useState<number>();

  async function ask() {
    setBusy(true);
    setAnswer(undefined);
    const status = await session.requestVerification();
    setBusy(false);
    setAnswer(status);
    if (status === 409) reread();
  }

  return (
    <div className="flex flex-col items-start gap-3 rounded-skin border-skin border-line bg-surface p-4">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <Badge tone={verified ? 'success' : 'warning'}>{verified ? text.badgeVerified : text.badgeUnverified}</Badge>
        <p className="min-w-0 break-all">{verified ? text.statusVerified(email) : text.statusUnverified(email)}</p>
      </div>
      {!verified && (
        <Button type="button" variant="secondary" loading={busy} onClick={() => void ask()}>
          {answer === 202 ? text.sendAgain : text.sendVerification}
        </Button>
      )}
      {/* Always here, so what appears in it is read out. */}
      <p role="status" className="type-small text-muted">
        {answer === undefined || (verified && answer !== 409) ? '' : answerText(text, answer)}
      </p>
    </div>
  );
}
