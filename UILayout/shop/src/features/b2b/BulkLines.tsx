import { Button } from '@kovan/ds/components/Button';
import { LineIssue } from '@kovan/ds/components/Business';
import type { PasteLineMark } from '@kovan/ds/components/Business';
import type { Tone } from '@kovan/ds/components/Feedback';
import { useText, useT } from '../../i18n';
import { orderText } from './orderText';
import { MOST_LINES, MOST_PIECES } from './parse';
import type { ParsedLine } from './parse';
import { pieceNet } from './pricing';

export function lineTone(line: ParsedLine): Tone {
  switch (line.check.kind) {
    case 'ok':
      return line.family?.source === 'partner' ? 'info' : 'success';
    case 'short':
    case 'choice':
    case 'too_many':
    case 'no_line':
      return 'warning';
    case 'merged':
      return 'neutral';
    default:
      return 'danger';
  }
}

export function useLineMarks() {
  const x = useText(orderText).bulk;
  return (lines: ParsedLine[]) => {
    const marks: (PasteLineMark | null)[] = [];
    const label = (line: ParsedLine) => {
      const c = line.check;
      if (c.kind === 'short') return x.short(c.available);
      if (c.kind === 'sold_out') return x.soldOut;
      if (c.kind === 'unknown') return x.unknown(c.code);
      if (c.kind === 'no_qty') return x.noQty;
      if (c.kind === 'bad_qty') return x.badQty(c.raw);
      if (c.kind === 'merged') return x.merged(c.into + 1);
      if (c.kind === 'choice') return x.choice;
      if (c.kind === 'no_vat') return x.noVat;
      if (c.kind === 'too_many') return x.tooMany(c.left);
      if (c.kind === 'no_line') return x.noLine;
      return x.ok;
    };
    for (const line of lines) marks[line.index] = { tone: lineTone(line), label: label(line) };
    return marks;
  };
}

export interface LineActions {
  lower: (line: ParsedLine) => void;
  replace: (line: ParsedLine, code: string) => void;
  remove: (line: ParsedLine) => void;
}

function Check({ line, actions, checking }: { line: ParsedLine; actions: LineActions; checking: boolean }) {
  const x = useText(orderText).bulk;
  const { pick } = useT();
  const tone = lineTone(line);
  const remove = (
    <Button variant="ghost" size="sm" onClick={() => actions.remove(line)}>
      {x.remove}
    </Button>
  );
  const c = line.check;
  if (checking) return <span className="type-small text-muted">{x.checking}</span>;
  switch (c.kind) {
    case 'ok':
      return <span className={tone === 'info' ? 'type-small text-info' : 'type-small text-success'}>{line.family?.kind === 'service' ? x.service : x.ok}</span>;
    case 'short':
      return (
        <LineIssue
          tone="warning"
          title={x.short(c.available)}
          actions={
            <>
              {c.available > 0 ? (
                <Button variant="secondary" size="sm" onClick={() => actions.lower(line)}>
                  {x.lower(c.available)}
                </Button>
              ) : null}
              {remove}
            </>
          }
        >
          {x.shortHint(line.variant?.stock ?? 0, line.inCart)}
        </LineIssue>
      );
    case 'sold_out':
      return (
        <LineIssue tone="danger" title={x.soldOut} actions={remove}>
          {x.soldOutHint}
        </LineIssue>
      );
    case 'unknown':
      return (
        <LineIssue tone="danger" title={x.unknown(c.code)} actions={remove}>
          {x.unknownHint}
        </LineIssue>
      );
    case 'choice':
      return (
        <LineIssue
          tone="warning"
          title={x.choice}
          actions={
            <>
              {c.options.map(({ family, variant }) => (
                <Button key={variant.product_id} variant="secondary" size="sm" onClick={() => actions.replace(line, variant.product_id)}>
                  {pick(family.name)}
                </Button>
              ))}
              {remove}
            </>
          }
        >
          {x.choiceHint}
        </LineIssue>
      );
    case 'no_vat':
      return (
        <LineIssue tone="danger" title={x.noVat} actions={remove}>
          {x.noVatHint}
        </LineIssue>
      );
    case 'too_many':
      return (
        <LineIssue tone="warning" title={x.tooMany(c.left)} actions={remove}>
          {x.tooManyHint(MOST_PIECES)}
        </LineIssue>
      );
    case 'no_line':
      return (
        <LineIssue tone="warning" title={x.noLine} actions={remove}>
          {x.noLineHint(MOST_LINES)}
        </LineIssue>
      );
    case 'no_qty':
      return (
        <LineIssue tone="danger" title={x.noQty} actions={remove}>
          {x.noQtyHint}
        </LineIssue>
      );
    case 'bad_qty':
      return (
        <LineIssue tone="danger" title={x.badQty(c.raw)} actions={remove}>
          {x.badQtyHint}
        </LineIssue>
      );
    case 'merged':
      return <span className="type-small text-muted">{x.merged(c.into + 1)}</span>;
  }
}

export function BulkLines({ lines, actions, caption, checking = false, priced = true }: { lines: ParsedLine[]; actions: LineActions; caption: string; checking?: boolean; priced?: boolean }) {
  const x = useText(orderText).bulk;
  const { pick, money } = useT();
  return (
    <div className="overflow-x-auto rounded-skin border-skin border-line">
      <table className="w-full border-collapse type-small">
        <caption className="sr-only">{caption}</caption>
        <thead className="bg-raised text-muted">
          <tr>
            <th scope="col" className="px-3 py-3 text-left font-semibold">
              {x.line}
            </th>
            <th scope="col" className="px-3 py-3 text-left font-semibold">
              {x.product}
            </th>
            <th scope="col" className="px-3 py-3 text-right font-semibold">
              {x.qty}
            </th>
            <th scope="col" className="px-3 py-3 text-right font-semibold">
              {x.unit}
            </th>
            <th scope="col" className="px-3 py-3 text-right font-semibold">
              {x.total}
            </th>
            <th scope="col" className="min-w-64 px-3 py-3 text-left font-semibold">
              {x.check}
            </th>
          </tr>
        </thead>
        <tbody>
          {lines.map((line) => {
            const unit = line.variant && priced && !checking ? pieceNet(line.variant.price, line.quantity) : undefined;
            const counted = line.check.kind === 'ok';
            return (
              <tr key={line.index} className="border-t border-line align-top">
                <td className="px-3 py-3 type-mono text-muted tabular-nums">{line.index + 1}</td>
                <td className="px-3 py-3">
                  <div className="flex flex-col">
                    <span className="font-semibold">{line.family ? pick(line.family.name) : '—'}</span>
                    <span className="type-mono text-muted">{line.sku}</span>
                  </div>
                </td>
                <td className="px-3 py-3 text-right tabular-nums">{line.quantity > 0 ? line.quantity : '—'}</td>
                <td className="px-3 py-3 text-right tabular-nums">{unit !== undefined ? money(unit) : '—'}</td>
                <td className="px-3 py-3 text-right tabular-nums">{unit !== undefined && counted && line.quantity > 0 ? money(unit * line.quantity) : '—'}</td>
                <td className="px-3 py-3">
                  <Check line={line} actions={actions} checking={checking} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
