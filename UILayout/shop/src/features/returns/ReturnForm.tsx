import { useId, useState } from 'react';
import type { FormEvent } from 'react';
import { useNavigate } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, QuantityControl } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { Select, Textarea } from '@kovan/ds/components/Field';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot } from '@kovan/ds/components/Product';
import { cx } from '@kovan/ds/lib/cx';
import { findVariantSync } from '../../api/catalog';
import type { Order, OrderLine } from '../../api/contract/orders';
import { returnsApi } from '../../api/orders';
import { useT, useText } from '../../i18n';
import { returnsText } from '../../i18n/returns';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';
import { REASONS, paidForPiece, refundFor, returnable, returnDeadline } from './policy';

export function ReturnForm({ order }: { order: Order }) {
  const x = useText(returnsText);
  const { money, date, pick } = useT();
  const hood = useSettings((s) => s.hood);
  const navigate = useNavigate();
  const linesId = useId();
  const reasonId = useId();
  const [picks, setPicks] = useState<Record<string, number>>({});
  const [reason, setReason] = useState('');
  const [note, setNote] = useState('');
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);

  const chosen = Object.entries(picks).map(([product_id, quantity]) => ({ product_id, quantity }));
  const amount = refundFor(order, picks);
  /** The reason is not one an engraved piece among the chosen comes back for. */
  const refused = reason !== '' && order.lines.some((line) => picks[line.product_id] !== undefined && !returnable(line, reason));
  const linesError = tried && chosen.length === 0 ? x.errorLines : refused ? x.errorEngraved : undefined;
  const reasonError = tried && !reason ? x.errorReason : undefined;

  const toggle = (line: OrderLine, on: boolean) =>
    setPicks((current) => {
      const next = { ...current };
      if (on) next[line.product_id] = line.quantity;
      else delete next[line.product_id];
      return next;
    });

  async function submit(event: FormEvent) {
    event.preventDefault();
    setTried(true);
    if (chosen.length === 0 || refused) {
      document.getElementById(`${linesId}-first`)?.focus();
      return;
    }
    if (!reason) {
      document.getElementById(reasonId)?.focus();
      return;
    }
    setBusy(true);
    setFailed(false);
    const input = { order_id: order.id, lines: chosen, reason };
    emit({
      name: 'return.requested',
      plain: { en: returnsText.en.hoodRequested, pl: returnsText.pl.hoodRequested },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { ...input, note: note.trim() || undefined, refund_amount: amount },
      proposed: true,
    });
    try {
      const created = await returnsApi.create(input);
      emit({
        name: 'erp.return_picking_created',
        plain: { en: returnsText.en.hoodPicking, pl: returnsText.pl.hoodPicking },
        source: 'swarog',
        destination: 'odoo',
        path: ['swarog', 'odoo'],
        payload: { return_id: created.id, erp_ref: order.erp_ref, picking_type: 'incoming', lines: created.lines },
        proposed: true,
      });
      navigate(`/account/returns/${created.id}`);
    } catch {
      setFailed(true);
      setBusy(false);
    }
  }

  return (
    <form noValidate onSubmit={submit} className="flex flex-col gap-6">
      <fieldset aria-describedby={linesError ? `${linesId}-error` : undefined} className="flex flex-col gap-3">
        <legend className="mb-2 type-title">{x.linesLegend}</legend>
        {order.lines.map((line, index) => {
          const picked = picks[line.product_id];
          return (
            <div
              key={line.product_id}
              className={cx('flex gap-4 rounded-skin border-skin bg-surface p-3 transition motion-strike', picked ? 'border-accent' : 'border-line')}
            >
              <div className="w-16 shrink-0">
                <ImageSlot shape={findVariantSync(line.product_id)?.family.shape ?? 'knife'} alt="" />
              </div>
              <div className="flex flex-1 flex-col gap-2">
                <Checkbox
                  id={index === 0 ? `${linesId}-first` : undefined}
                  checked={picked !== undefined}
                  aria-invalid={linesError ? true : undefined}
                  onChange={(e) => toggle(line, e.target.checked)}
                  label={<LineLabel line={line} />}
                  hint={`${x.bought(line.quantity)} · ${money(paidForPiece(line))}${line.engraving ? `. ${x.engraved}` : ''}`}
                />
                {picked !== undefined && line.quantity > 1 ? (
                  <QuantityControl
                    label={x.qtyLabel(pick(line.name))}
                    value={picked}
                    max={line.quantity}
                    onChange={(value) => setPicks((current) => ({ ...current, [line.product_id]: value }))}
                    refusal={x.qtyMax}
                    decreaseLabel={x.decrease}
                    increaseLabel={x.increase}
                  />
                ) : null}
              </div>
            </div>
          );
        })}
        {linesError ? (
          <p id={`${linesId}-error`} className="type-small text-danger">
            {linesError}
          </p>
        ) : null}
      </fieldset>

      <Select id={reasonId} label={x.reasonLabel} value={reason} error={reasonError} onChange={(e) => setReason(e.target.value)}>
        <option value="" disabled>
          {x.reasonPlaceholder}
        </option>
        {REASONS.map((code) => (
          <option key={code} value={code}>
            {x.reasons[code]}
          </option>
        ))}
      </Select>

      <Textarea label={x.noteLabel} hint={x.noteHint} rows={3} value={note} maxLength={500} onChange={(e) => setNote(e.target.value)} />

      <section aria-labelledby={`${linesId}-refund`} className="flex flex-col gap-3 rounded-skin border-skin border-line bg-raised p-4">
        <h3 id={`${linesId}-refund`} className="type-title">
          {x.refundTitle}
        </h3>
        <div className="flex items-baseline justify-between gap-4">
          <span className="text-muted">{x.refundAmount}</span>
          <HoodMarker on={hood} label="stripe.refund">
            <span aria-live="polite" className="type-heading tabular-nums">
              {amount > 0 ? money(amount) : '—'}
            </span>
          </HoodMarker>
        </div>
        {amount === 0 ? <p className="type-small text-muted">{x.refundNothing}</p> : null}
        <ul className="flex flex-col gap-1 type-small text-muted">
          <li>{x.refundTo[order.payment.method]}</li>
          <li>{x.refundTiming}</li>
          <li>{x.shippingFree}</li>
          <li>{x.windowNote(date(returnDeadline(order)))}</li>
        </ul>
      </section>

      {failed ? (
        <Banner tone="danger" title={x.errorSubmit}>
          {x.errorSubmitBody}
        </Banner>
      ) : null}

      <Button type="submit" size="lg" block loading={busy}>
        {x.submit}
      </Button>
    </form>
  );
}

function LineLabel({ line }: { line: OrderLine }) {
  const { pick } = useT();
  return (
    <span className="flex flex-col">
      <span className="font-semibold">{pick(line.name)}</span>
      <span className="type-small text-muted">{pick(line.detail)}</span>
    </span>
  );
}
