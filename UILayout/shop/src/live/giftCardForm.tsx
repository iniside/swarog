/** The field for the code of a gift card. The code is kept only in the field: never in the address, a log or the browser's storage. */
import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../i18n/core';
import { giftCardText } from './checkout/giftCardText';
import type { GiftCard, MyCards } from './giftCards';

export function AddCardForm({ add, busy = false, onAdded }: { add: MyCards['add']; busy?: boolean; onAdded?: (card: GiftCard) => void }) {
  const t = useText(giftCardText);
  const [code, setCode] = useState('');
  const [adding, setAdding] = useState(false);
  const [told, setTold] = useState<GiftCard | string>();

  async function send() {
    if (adding || code.trim() === '') return;
    setAdding(true);
    setTold(undefined);
    const answer = await add(code.trim());
    setAdding(false);
    setTold(answer);
    if (typeof answer === 'string') return;
    setCode('');
    onAdded?.(answer);
  }
  return (
    <>
      <form
        noValidate
        className="flex items-end gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        <Input className="flex-1" label={t.code} autoComplete="off" autoCapitalize="characters" spellCheck={false} maxLength={256} value={code} error={typeof told === 'string' ? (t.codeRefused[told] ?? t.codeFailed) : undefined} onChange={(event) => setCode(event.target.value)} />
        <Button type="submit" variant="secondary" loading={adding} disabled={busy}>
          {t.add}
        </Button>
      </form>
      <p role="status" className="type-small text-muted">
        {typeof told === 'object' && t.added(told.number)}
      </p>
    </>
  );
}
