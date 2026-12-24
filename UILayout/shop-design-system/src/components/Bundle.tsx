import { Fragment } from 'react';
import type { ReactNode } from 'react';
import { Plus } from 'lucide-react';
import { cx } from '../lib/cx';
import { Badge } from './Feedback';
import { ImageSlot } from './Product';
import type { SilhouetteShape } from './Product';

export interface BundlePiece {
  key: string;
  name: string;
  shape: SilhouetteShape;
  note?: string;
  current?: boolean;
  /** A picture in place of the shape's silhouette. */
  image?: string;
}

export interface BundleCardProps {
  title: string;
  blurb?: string;
  pieces: BundlePiece[];
  listPrice: string;
  listLabel: string;
  price: string;
  priceLabel: string;
  saving: string;
  action?: ReactNode;
  /** Controls that pick what fills the pieces, shown above the price. */
  choices?: ReactNode;
  footnote?: ReactNode;
  headingLevel?: 'h3' | 'h4';
  className?: string;
}

export function BundleCard({ title, blurb, pieces, listPrice, listLabel, price, priceLabel, saving, action, choices, footnote, headingLevel = 'h3', className }: BundleCardProps) {
  const Heading = headingLevel;
  return (
    <article className={cx('flex flex-col gap-6 rounded-skin border-skin border-line bg-surface p-5 shadow-1 md:p-6', className)}>
      <div className="flex flex-col gap-1">
        <Heading className="type-title">{title}</Heading>
        {blurb && <p className="type-body text-muted">{blurb}</p>}
      </div>
      <ul className="flex flex-wrap items-start gap-2 sm:gap-3">
        {pieces.map((piece, i) => (
          <Fragment key={piece.key}>
            {i > 0 && (
              <li aria-hidden="true" className="flex h-20 items-center text-muted sm:h-24">
                <Plus className="size-5" />
              </li>
            )}
            <li className="flex w-20 flex-col gap-2 sm:w-24">
              <div className={cx('overflow-hidden rounded-skin border-strong', piece.current ? 'border-accent' : 'border-surface')}>
                <ImageSlot shape={piece.shape} image={piece.image} alt="" lit={piece.current} className="w-full" />
              </div>
              <span className="type-caption text-text">{piece.name}</span>
              {piece.note && <span className="type-caption text-warning">{piece.note}</span>}
            </li>
          </Fragment>
        ))}
      </ul>
      {choices}
      <div className="flex flex-col gap-4 border-t-hairline border-line pt-4 sm:flex-row sm:items-end sm:justify-between">
        <div className="flex flex-col gap-1">
          <div className="flex flex-wrap items-baseline gap-3">
            <span className="type-heading text-text">
              <span className="sr-only">{priceLabel} </span>
              {price}
            </span>
            <s className="type-body text-muted">
              <span className="sr-only">{listLabel} </span>
              {listPrice}
            </s>
          </div>
          <div>
            <Badge tone="accent">{saving}</Badge>
          </div>
        </div>
        {action && <div className="shrink-0">{action}</div>}
      </div>
      {footnote}
    </article>
  );
}
