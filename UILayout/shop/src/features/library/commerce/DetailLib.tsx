import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { QaItem, RatingBreakdown, ReviewCard, SourceFrame, SpecTable, TabStrip } from '@kovan/ds/components/ProductDetail';
import { BundleCard } from '@kovan/ds/components/Bundle';
import { CompareTable, OptionSwatch, PriceLines } from '@kovan/ds/components/Configure';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { commerceText } from '../text/commerce';
import { fam, priceOf } from './data';

type TabId = 'about' | 'specs' | 'care';

export function DetailLib() {
  const text = useText(commerceText).detail;
  const { pick, money } = useT();
  const [tab, setTab] = useState<TabId>('about');
  const [lit, setLit] = useState(true);
  const [frameLit, setFrameLit] = useState(true);
  const [reviewLit, setReviewLit] = useState(true);
  const [helpful, setHelpful] = useState(false);
  const [wood, setWood] = useState('walnut');
  const [finish, setFinish] = useState('satin');

  const chef = fam('chef-210');
  const paring = fam('paring-90');
  const oil = fam('care-oil');
  const santoku = fam('santoku-165');
  const bread = fam('bread-240');
  const pieces = [chef, paring, oil];
  const list = pieces.reduce((sum, piece) => sum + priceOf(piece.id), 0);
  const setPrice = Math.round((list * 0.9) / 100) * 100;
  const base = priceOf('chef-210');

  const photos = (count: number) => ({ count, shape: chef.shape, alt: text.photoAlt, label: text.photosLabel(count) });
  const review = (index: number, extra: Partial<Parameters<typeof ReviewCard>[0]> = {}) => (
    <ReviewCard
      author={text.reviewAuthors[index] ?? ''}
      rating={5 - (index % 2)}
      ratingLabel={text.ratingLabel(5 - (index % 2))}
      date={text.reviewDate}
      verified={text.verified}
      themes={text.themes}
      text={text.reviewText}
      photos={photos(0)}
      {...extra}
    />
  );
  const tabs: { id: TabId; label: string }[] = [
    { id: 'about', label: text.tabs.about },
    { id: 'specs', label: text.tabs.specs },
    { id: 'care', label: text.tabs.care },
  ];
  const mark = (on: boolean, off: () => void) => (on ? { label: text.markLabel, clearLabel: text.markClear, onClear: off } : undefined);

  return (
    <LibSection id="product-detail" title={text.title} lead={text.lead}>
      <Specimen name="TabStrip">
        <StateRow label={text.tabsState} stack>
          <TabStrip items={tabs} active={tab} onChange={(id) => setTab(id as TabId)} label={text.tabsLabel}>
            <p className="type-body py-4">{text.tabBody[tab]}</p>
          </TabStrip>
        </StateRow>
      </Specimen>

      <Specimen name="SpecTable">
        <StateRow label={text.specPlain} stack>
          <SpecTable rows={text.specs} caption={text.specCaption} />
        </StateRow>
        <StateRow label={text.specLit} stack>
          <SpecTable rows={text.specs} caption={text.specCaption} highlight={lit ? { index: 1, label: text.markLabel, clearLabel: text.markClear, onClear: () => setLit(false) } : undefined} />
          {!lit ? (
            <Button variant="ghost" size="sm" onClick={() => setLit(true)}>
              {text.specLit}
            </Button>
          ) : null}
        </StateRow>
      </Specimen>

      <Specimen name="SourceFrame">
        <StateRow label={text.frameNone} stack>
          <SourceFrame>
            <p className="type-body">{text.frameText}</p>
          </SourceFrame>
        </StateRow>
        <StateRow label={text.frameMarked} stack>
          <SourceFrame mark={mark(frameLit, () => setFrameLit(false))}>
            <p className="type-body">{text.frameText}</p>
          </SourceFrame>
          {!frameLit ? (
            <Button variant="ghost" size="sm" onClick={() => setFrameLit(true)}>
              {text.frameMarked}
            </Button>
          ) : null}
        </StateRow>
      </Specimen>

      <Specimen name="RatingBreakdown">
        <StateRow label={text.breakdownTitle} stack>
          <div className="max-w-sm">
            <RatingBreakdown
              title={text.breakdownTitle}
              rowLabel={text.breakdownRow}
              counts={[
                { stars: 5, count: 94 },
                { stars: 4, count: 22 },
                { stars: 3, count: 6 },
                { stars: 2, count: 3 },
                { stars: 1, count: 1 },
              ]}
            />
          </div>
        </StateRow>
      </Specimen>

      <Specimen name="ReviewCard">
        <StateRow label={text.reviewStates.plain} stack>
          {review(0, { helpful: { summary: text.helpfulSummary, buttonLabel: text.helpfulButton, pressed: helpful, onToggle: () => setHelpful((v) => !v) } })}
        </StateRow>
        <StateRow label={text.reviewStates.photo} stack>
          {review(1, { photos: photos(3) })}
        </StateRow>
        <StateRow label={text.reviewStates.reply} stack>
          {review(2, { reply: { title: text.replyTitle, text: text.replyText } })}
        </StateRow>
        <StateRow label={text.reviewStates.lit} stack>
          {review(3, { mark: mark(reviewLit, () => setReviewLit(false)) })}
          {!reviewLit ? (
            <Button variant="ghost" size="sm" onClick={() => setReviewLit(true)}>
              {text.reviewStates.lit}
            </Button>
          ) : null}
        </StateRow>
      </Specimen>

      <Specimen name="QaItem">
        <StateRow label={text.qaStates.forge} stack>
          <QaItem question={text.question} author={text.reviewAuthors[0] ?? ''} asked={text.asked} answer={{ by: text.forgeBy, author: 'Marcin', text: text.forgeAnswer, forge: true, at: text.answeredAt }} />
        </StateRow>
        <StateRow label={text.qaStates.buyer} stack>
          <QaItem question={text.question} author={text.reviewAuthors[1] ?? ''} asked={text.asked} answer={{ by: text.buyerBy, author: text.reviewAuthors[2] ?? '', text: text.buyerAnswer, forge: false, at: text.answeredAt }} />
        </StateRow>
        <StateRow label={text.qaStates.open} stack>
          <QaItem question={text.question} author={text.reviewAuthors[3] ?? ''} asked={text.asked} pending={text.pending} />
        </StateRow>
      </Specimen>

      <Specimen name="BundleCard">
        <StateRow label={text.bundleTitle} stack>
          <div className="max-w-xl">
            <BundleCard
              title={text.bundleTitle}
              blurb={text.bundleBlurb}
              pieces={pieces.map((piece, index) => ({ key: piece.id, name: pick(piece.name), shape: piece.shape, current: index === 0, note: index === 0 ? text.bundleCurrent : undefined }))}
              listLabel={text.bundleList}
              listPrice={money(list)}
              priceLabel={text.bundlePrice}
              price={money(setPrice)}
              saving={text.bundleSaving(money(list - setPrice))}
              action={<Button block>{text.bundleAdd}</Button>}
            />
          </div>
        </StateRow>
      </Specimen>

      <Specimen name="OptionSwatch">
        <StateRow label={text.swatchState} stack>
          <OptionSwatch
            legend={text.swatchLegend}
            unavailableLabel={text.swatchUnavailable}
            value={wood}
            onChange={setWood}
            options={[
              { value: 'oak', label: text.swatches.oak, available: true, tint: 'oak' },
              { value: 'walnut', label: text.swatches.walnut, available: true, tint: 'walnut' },
              { value: 'ash', label: text.swatches.ash, available: false, tint: 'ash', note: text.swatchNote },
              { value: 'none', label: text.swatches.none, available: true, tint: 'none' },
            ]}
          />
          <OptionSwatch
            legend={text.swatches.satin}
            unavailableLabel={text.swatchUnavailable}
            value={finish}
            onChange={setFinish}
            options={[
              { value: 'satin', label: text.swatches.satin, available: true, tint: 'satin' },
              { value: 'forge', label: text.swatches.forge, available: true, tint: 'forge' },
            ]}
          />
        </StateRow>
      </Specimen>

      <Specimen name="PriceLines">
        <StateRow label={text.priceLinesTitle} stack>
          <div className="max-w-md">
            <PriceLines
              title={text.priceLinesTitle}
              lines={[
                { key: 'base', label: text.priceLines.base, amount: money(base) },
                { key: 'wood', label: text.priceLines.wood, amount: money(4000) },
                { key: 'engraving', label: text.priceLines.engraving, detail: text.priceLines.engravingDetail, amount: money(6000) },
              ]}
              totalLabel={text.priceTotal}
              total={money(base + 10000)}
              footnote={text.priceFootnote}
            />
          </div>
        </StateRow>
      </Specimen>

      <Specimen name="CompareTable">
        <StateRow label={text.compareState} stack>
          <CompareTable
            caption={text.compareCaption}
            corner={text.compareCorner}
            differsLabel={text.compareDiffers}
            columns={[chef, santoku, bread].map((family) => ({ key: family.id, header: <span className="type-title">{pick(family.name)}</span> }))}
            rows={[
              { key: 'length', label: text.compareRows.length, cells: ['210 mm', '165 mm', '240 mm'], differs: true },
              { key: 'steel', label: text.compareRows.steel, cells: [text.specs[0]?.value, text.specs[0]?.value, text.specs[0]?.value], differs: false },
              { key: 'weight', label: text.compareRows.weight, cells: ['182 g', '150 g', '196 g'], differs: true },
              { key: 'handle', label: text.compareRows.handle, cells: [text.specs[3]?.value, text.specs[3]?.value, text.specs[3]?.value], differs: false },
            ]}
          />
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
