import { useState } from 'react';
import type { ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { ImageSlot, Price, ProductCard, ProductGallery, StockIndicator, VariantPicker } from '@kovan/ds/components/Product';
import type { SilhouetteShape } from '@kovan/ds/components/Product';
import { ProductRow } from '@kovan/ds/components/Browse';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { commerceText } from '../text/commerce';
import { fam, priceOf, productLink, roundUp } from './data';

const SHAPES: SilhouetteShape[] = ['knife', 'pan', 'axe', 'tool', 'hook', 'candle', 'bottle', 'neutral'];
const RATIOS = ['square', 'portrait', 'wide'] as const;

function Cell({ children }: { children: ReactNode }) {
  return <div className="w-40">{children}</div>;
}

export function ProductLib() {
  const text = useText(commerceText).product;
  const { t, pick, money, net } = useT();
  const reduced = (lowest: number) => ({ lowest: money(lowest), label: t.product.lowestBefore, current: t.product.priceNow });
  const [variant, setVariant] = useState('m');
  const [view, setView] = useState(0);
  const chef = fam('chef-210');
  const pan = fam('pan-carbon');
  const axe = fam('axe-splitting');
  const oil = fam('care-oil');
  const p = priceOf('chef-210');

  const stock = {
    in: <StockIndicator tone="success" label={text.stock.in} detail={text.stock.inDetail} />,
    low: <StockIndicator tone="warning" label={text.stock.low} detail={text.stock.lowDetail} />,
    out: <StockIndicator tone="danger" label={text.stock.out} detail={text.stock.outDetail} />,
  };
  const save = (name: string) => (
    <Button variant="ghost" size="sm" aria-label={text.saveAria(name)} iconStart={<Icon name="heart" size="sm" />}>
      {text.save}
    </Button>
  );

  return (
    <LibSection id="product" title={text.title} lead={text.lead}>
      <Specimen name="ImageSlot" note={text.slotNote}>
        <StateRow label={text.silhouettes}>
          {SHAPES.map((shape) => (
            <Cell key={shape}>
              <ImageSlot shape={shape} alt={text.shapes[shape]} caption={text.shapes[shape]} />
            </Cell>
          ))}
        </StateRow>
        <StateRow label={text.ratios}>
          {RATIOS.map((ratio) => (
            <Cell key={ratio}>
              <ImageSlot shape="knife" ratio={ratio} alt={text.ratio[ratio]} caption={text.ratio[ratio]} />
            </Cell>
          ))}
        </StateRow>
        <StateRow label={text.lighting}>
          <Cell>
            <ImageSlot shape="pan" alt={text.unlit} caption={text.unlit} />
          </Cell>
          <Cell>
            <ImageSlot shape="pan" lit alt={text.lit} caption={text.lit} />
          </Cell>
          <Cell>
            <ImageSlot shape="axe" lit alt={text.captionSample} caption={text.captionSample} />
          </Cell>
        </StateRow>
      </Specimen>

      <Specimen name="Price">
        <StateRow label={text.plain}>
          <Price amount={money(p)} />
        </StateRow>
        <StateRow label={text.sale}>
          <Price amount={money(p)} reduction={reduced(roundUp(p, 1.2))} />
        </StateRow>
        <StateRow label={text.netGross}>
          <Price amount={money(p)} secondary={text.netLine(money(net(p)))} />
        </StateRow>
        <StateRow label={text.large}>
          <Price size="lg" amount={money(p)} reduction={reduced(roundUp(p, 1.2))} />
        </StateRow>
        <StateRow label={text.hiddenState}>
          <Price amount={money(p)} hidden={text.hiddenPrice} />
        </StateRow>
      </Specimen>

      <Specimen name="StockIndicator">
        <StateRow label={text.stockStates} stack>
          {stock.in}
          {stock.low}
          <StockIndicator tone="warning" label={text.stock.last} detail={text.stock.lastDetail} />
          {stock.out}
          <StockIndicator tone="info" label={text.stock.made} detail={text.stock.madeDetail} />
          <StockIndicator tone="neutral" label={text.stock.partner} detail={text.stock.partnerDetail} />
        </StateRow>
      </Specimen>

      <Specimen name="ProductCard" className="grid-cols-1 sm:grid-cols-2 xl:grid-cols-4">
        <StateRow label={text.cardStates.normal} stack>
          <ProductCard name={pick(chef.name)} subtitle={pick(chef.tagline)} shape={chef.shape} price={<Price amount={money(p)} />} stock={stock.in} link={productLink(chef.id)} />
        </StateRow>
        <StateRow label={text.cardStates.sale} stack>
          <ProductCard
            name={pick(pan.name)}
            subtitle={pick(pan.tagline)}
            shape={pan.shape}
            badge={text.saleBadge}
            price={<Price amount={money(priceOf(pan.id))} reduction={reduced(roundUp(priceOf(pan.id), 1.25))} />}
            stock={stock.in}
            link={productLink(pan.id)}
          />
        </StateRow>
        <StateRow label={text.cardStates.low} stack>
          <ProductCard name={pick(axe.name)} shape={axe.shape} price={<Price amount={money(priceOf(axe.id))} />} stock={stock.low} link={productLink(axe.id)} />
        </StateRow>
        <StateRow label={text.cardStates.sold} stack>
          <ProductCard
            name={pick(chef.name)}
            shape={chef.shape}
            price={<Price amount={money(p)} />}
            stock={stock.out}
            link={productLink(chef.id)}
            actions={<Button variant="secondary" size="sm">{text.notify}</Button>}
          />
        </StateRow>
        <StateRow label={text.cardStates.badge} stack>
          <ProductCard name={pick(oil.name)} shape={oil.shape} badge={text.newBadge} price={<Price amount={money(priceOf(oil.id))} />} stock={stock.in} link={productLink(oil.id)} />
        </StateRow>
        <StateRow label={text.cardStates.actions} stack>
          <ProductCard
            name={pick(pan.name)}
            shape={pan.shape}
            price={<Price amount={money(priceOf(pan.id))} />}
            stock={stock.in}
            link={productLink(pan.id)}
            actions={
              <>
                <Button size="sm" iconStart={<Icon name="cart" size="sm" />}>
                  {text.addToCart}
                </Button>
                {save(pick(pan.name))}
              </>
            }
          />
        </StateRow>
        <StateRow label={text.cardStates.reason} stack>
          <ProductCard name={pick(oil.name)} shape={oil.shape} reason={text.reason} price={<Price amount={money(priceOf(oil.id))} />} link={productLink(oil.id)} />
        </StateRow>
      </Specimen>

      <Specimen name="ProductRow">
        <StateRow label={text.rowStates.normal} stack>
          <ProductRow name={pick(chef.name)} subtitle={pick(chef.tagline)} shape={chef.shape} price={<Price amount={money(p)} />} stock={stock.in} link={productLink(chef.id)} />
        </StateRow>
        <StateRow label={text.rowStates.meta} stack>
          <ProductRow
            name={pick(pan.name)}
            shape={pan.shape}
            badge={text.saleBadge}
            reason={text.reason}
            meta={<span className="type-caption text-muted">{text.rowMeta}</span>}
            price={<Price amount={money(priceOf(pan.id))} reduction={reduced(roundUp(priceOf(pan.id), 1.25))} />}
            stock={stock.low}
            link={productLink(pan.id)}
            actions={<Button size="sm">{text.addToCart}</Button>}
          />
        </StateRow>
        <StateRow label={text.rowStates.sold} stack>
          <ProductRow name={pick(axe.name)} shape={axe.shape} price={<Price amount={money(priceOf(axe.id))} />} stock={stock.out} link={productLink(axe.id)} />
        </StateRow>
      </Specimen>

      <Specimen name="VariantPicker">
        <StateRow label={text.variantStates}>
          <VariantPicker
            label={text.variantLabel}
            unavailableLabel={text.variantUnavailable}
            value={variant}
            onChange={setVariant}
            options={[
              { value: 's', label: text.variants.s, available: true },
              { value: 'm', label: text.variants.m, available: true },
              { value: 'l', label: text.variants.l, available: false, note: text.variantNote },
            ]}
          />
        </StateRow>
      </Specimen>

      <Specimen name="ProductGallery">
        <StateRow label={text.galleryState} stack>
          <div className="max-w-md">
            <ProductGallery shape={chef.shape} name={pick(chef.name)} views={text.galleryViews} active={view} onSelect={setView} />
          </div>
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
