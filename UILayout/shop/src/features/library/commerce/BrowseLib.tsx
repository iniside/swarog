import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { StatusPill } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import { DropBanner, FilterGroup, FreeShippingMeter, GiftSlip, Hero, Highlight, MakingStrip, ProofTicker, SectionHead } from '@kovan/ds/components/Browse';
import { Viewer3D } from '@kovan/ds/components/Viewer3D';
import { FREE_SHIPPING_FROM } from '../../../state/cart';
import { useT, useText } from '../../../i18n';
import { productText } from '../../../i18n/product';
import { LibSection, Specimen, StateRow } from '../kit';
import { commerceText } from '../text/commerce';
import { fam } from './data';

export function ViewerLib() {
  const text = useText(commerceText).viewer;
  const labels = useText(productText).viewer;
  const { pick } = useT();
  const chef = fam('chef-210');
  return (
    <LibSection id="viewer" title={text.title} lead={text.lead}>
      <article className="grid gap-5 rounded-skin border-hairline border-line bg-surface p-5 lg:grid-cols-2">
        <div className="max-w-lg">
          <Viewer3D shape={chef.shape} alt={pick(chef.name)} model={chef.model} wood="walnut" finish="satin" ratio="square" labels={labels} />
        </div>
        <div className="grid content-start gap-3">
          <h3 className="type-mono text-text">{text.name}</h3>
          <p className="type-body text-muted">{text.fallback}</p>
          <p className="type-body text-muted">{text.reduced}</p>
          <p className="type-body text-muted">{text.keys}</p>
        </div>
      </article>
    </LibSection>
  );
}

export function BrowseLib() {
  const text = useText(commerceText).browse;
  const { money } = useT();
  const [woods, setWoods] = useState<number[]>([1]);
  const goal = FREE_SHIPPING_FROM;
  const far = Math.round(goal * 0.3);
  const near = Math.round(goal * 0.88);

  const drop = (left: number, status: 'open' | 'upcoming' | 'sold') => (
    <DropBanner
      eyebrow={text.dropEyebrow}
      title={text.dropTitle}
      lead={text.dropLead}
      shape="knife"
      alt={text.dropAlt}
      status={
        status === 'open' ? <StatusPill tone="accent" live label={text.dropLive} /> : status === 'upcoming' ? <StatusPill tone="info" label={text.dropSoon} /> : <StatusPill tone="neutral" label={text.dropGone} />
      }
      left={left}
      batch={12}
      leftLabel={text.dropLeft(left)}
      meterLabel={text.dropMeter}
      dimmed={status === 'sold'}
      actions={
        status === 'open' ? <Button>{text.dropBuy}</Button> : status === 'upcoming' ? <Button variant="secondary">{text.dropRemind}</Button> : <Button variant="secondary">{text.dropWaitlist}</Button>
      }
      note={status === 'sold' ? undefined : text.dropNote}
    />
  );

  return (
    <LibSection id="browse" title={text.title} lead={text.lead}>
      <Specimen name="Hero">
        <Hero
          eyebrow={text.heroEyebrow}
          title={text.heroTitle}
          lead={text.heroLead}
          media={<ImageSlot shape="knife" ratio="wide" lit alt={text.heroTitle} />}
          actions={
            <>
              <Link to="/products?category=knives" className={buttonClass({ variant: 'primary', size: 'lg' })}>
                {text.heroShop}
              </Link>
              <Link to="/about" className={buttonClass({ variant: 'secondary', size: 'lg' })}>
                {text.heroStory}
              </Link>
            </>
          }
          footnote={text.heroFoot}
        />
      </Specimen>

      <Specimen name="SectionHead">
        <SectionHead title={text.sectionTitle} reason={text.sectionReason} action={<Link to="/products" className={buttonClass({ variant: 'ghost', size: 'sm' })}>{text.sectionAction}</Link>} />
        <SectionHead title={text.sectionTitle} />
      </Specimen>

      <Specimen name="DropBanner">
        <StateRow label={text.dropStates.open} stack>
          {drop(3, 'open')}
        </StateRow>
        <StateRow label={text.dropStates.upcoming} stack>
          {drop(12, 'upcoming')}
        </StateRow>
        <StateRow label={text.dropStates.sold} stack>
          {drop(0, 'sold')}
        </StateRow>
      </Specimen>

      <Specimen name="FilterGroup">
        <FilterGroup legend={text.filterLegend}>
          {text.filterOptions.map((option, index) => (
            <Checkbox
              key={option}
              label={option}
              checked={woods.includes(index)}
              onChange={(event) => {
                const on = event.currentTarget.checked;
                setWoods((current) => (on ? [...current, index] : current.filter((i) => i !== index)));
              }}
            />
          ))}
        </FilterGroup>
      </Specimen>

      <Specimen name="FreeShippingMeter">
        <StateRow label={text.meterStates.far} stack>
          <FreeShippingMeter value={far} goal={goal} label={text.meterLabel} message={text.meterFar(money(goal - far))} />
        </StateRow>
        <StateRow label={text.meterStates.near} stack>
          <FreeShippingMeter value={near} goal={goal} label={text.meterLabel} message={text.meterNear(money(goal - near))} action={<Button variant="secondary" size="sm">{text.meterAction}</Button>} />
        </StateRow>
        <StateRow label={text.meterStates.done} stack>
          <FreeShippingMeter value={goal} goal={goal} done label={text.meterLabel} message={text.meterDone} />
        </StateRow>
      </Specimen>

      <Specimen name="ProofTicker">
        <ProofTicker items={text.tickerItems} label={text.tickerLabel} pauseLabel={text.tickerPause} playLabel={text.tickerPlay} />
      </Specimen>

      <Specimen name="GiftSlip" className="md:grid-cols-2">
        <StateRow label={text.slipStates.message} stack>
          <GiftSlip title={text.slipTitle} lines={text.slipLines} message={text.slipMessage} messageEmpty={text.slipEmpty} dateLabel={text.slipDateLabel} date={text.slipDate} footer={text.slipFooter} wrapLabel={text.slipWrap} />
        </StateRow>
        <StateRow label={text.slipStates.empty} stack>
          <GiftSlip title={text.slipTitle} lines={text.slipLines} messageEmpty={text.slipEmpty} footer={text.slipFooter} wrapLabel={text.slipWrap} />
        </StateRow>
      </Specimen>

      <Specimen name="Highlight">
        <StateRow label={text.highlightState}>
          <p className="type-body-lg">
            <Highlight text={text.highlightText} terms={text.highlightTerms} />
          </p>
        </StateRow>
      </Specimen>

      <Specimen name="MakingStrip">
        <MakingStrip steps={text.making} />
      </Specimen>
    </LibSection>
  );
}
