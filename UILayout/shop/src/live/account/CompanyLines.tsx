import { useText } from '../../i18n/core';
import { useNetGross } from '../CompanyParts';
import { companyText } from '../companyText';
import type { LiveOrder } from '../orders';

/** The products of something bought for a company, net first. */
export function CompanyLines({ title, lines, currency }: { title: string; lines: LiveOrder['lines']; currency: string }) {
  const y = useText(companyText);
  const both = useNetGross(currency);
  return (
    <section aria-label={title} className="flex flex-col gap-3 border-t border-line pt-4">
      <h2 className="type-title">{title}</h2>
      <ul className="flex flex-col gap-2">
        {lines.map((line, at) => (
          <li key={at} className="flex justify-between gap-4">
            <span className="flex flex-col">
              <span>
                {line.title} × {line.quantity}
              </span>
              <span className="type-small text-muted">{y.each(both(line.net, line.unitPrice))}</span>
            </span>
            <span className="tabular-nums">{both(line.netTotal, line.unitPrice * line.quantity)}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
