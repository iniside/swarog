import { useMemo, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, QuantityControl, Radio, Segmented, Switch } from '@kovan/ds/components/Choice';
import {
  Avatar,
  Badge,
  Banner,
  Chip,
  Countdown,
  Progress,
  Rating,
  Skeleton,
  StatusPill,
  Tag,
  formatRemaining,
  toneBorder,
  toneDot,
  toneText,
} from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { cx } from '@kovan/ds/lib/cx';
import { useText } from '../../../i18n';
import { clock } from '../../../state/clock';
import { LibSection, Specimen, StateRow } from '../kit';
import { controlsText } from '../text/controls';

const TONES: Tone[] = ['neutral', 'accent', 'success', 'warning', 'danger', 'info'];
const MIN = 60 * 1000;
type ChipKey = 'carbon' | 'oak' | 'inStock' | 'under400';
const CHIPS: ChipKey[] = ['carbon', 'oak', 'inStock', 'under400'];

export function ChoicesSection() {
  const x = useText(controlsText);
  const c = x.c;
  const [checks, setChecks] = useState({ gift: false, oil: true, terms: false });
  const [delivery, setDelivery] = useState('courier');
  const [alerts, setAlerts] = useState(true);
  const [dark, setDark] = useState(false);
  const [view, setView] = useState<'grid' | 'list'>('grid');
  const [sort, setSort] = useState<'popular' | 'cheapest' | 'newest'>('popular');
  const [qty, setQty] = useState(2);
  const [qtyMax, setQtyMax] = useState(3);
  const [selected, setSelected] = useState(true);
  const [chips, setChips] = useState<ChipKey[]>(CHIPS);

  const sortOptions = [
    { value: 'popular' as const, label: c.popular },
    { value: 'cheapest' as const, label: c.cheapest },
    { value: 'newest' as const, label: c.newest },
  ];

  return (
    <LibSection id="choices" title={c.title} lead={c.lead}>
      <Specimen name="Checkbox">
        <StateRow label={`${c.unchecked} / ${c.checked}`} stack>
          <Checkbox label={c.giftWrap} hint={c.giftHint} checked={checks.gift} onChange={(event) => setChecks({ ...checks, gift: event.currentTarget.checked })} />
          <Checkbox label={c.oilAdd} checked={checks.oil} onChange={(event) => setChecks({ ...checks, oil: event.currentTarget.checked })} />
          <Checkbox label={c.terms} required checked={checks.terms} onChange={(event) => setChecks({ ...checks, terms: event.currentTarget.checked })} />
        </StateRow>
        <StateRow label={`${x.common.disabled} / ${c.disabledChecked}`} stack>
          <Checkbox label={c.engrave} disabled />
          <Checkbox label={c.oilAdd} disabled checked readOnly />
        </StateRow>
      </Specimen>
      <Specimen name="Radio">
        <fieldset className="grid gap-1">
          <legend className="type-small mb-2 font-semibold text-text">{c.deliveryLegend}</legend>
          <Radio name="lib-delivery" label={c.courier} checked={delivery === 'courier'} onChange={() => setDelivery('courier')} />
          <Radio name="lib-delivery" label={c.locker} hint={c.lockerHint} checked={delivery === 'locker'} onChange={() => setDelivery('locker')} />
          <Radio name="lib-delivery" label={c.pickup} disabled checked={false} readOnly />
        </fieldset>
      </Specimen>
      <Specimen name="Switch">
        <StateRow label={`${c.unchecked} / ${c.checked}`} stack>
          <Switch label={c.alerts} hint={c.alertsHint} checked={alerts} onChange={(event) => setAlerts(event.currentTarget.checked)} />
          <Switch label={c.darkMode} checked={dark} onChange={(event) => setDark(event.currentTarget.checked)} />
        </StateRow>
        <StateRow label={`${x.common.disabled} / ${c.disabledChecked}`} stack>
          <Switch label={c.hood} disabled checked={false} readOnly />
          <Switch label={c.hood} disabled checked readOnly />
        </StateRow>
      </Specimen>
      <Specimen name="Segmented">
        <StateRow label={c.medium}>
          <Segmented label={c.viewLabel} value={view} onChange={setView} options={[{ value: 'grid', label: c.grid }, { value: 'list', label: c.list }]} />
          <Segmented label={c.sortLabel} value={sort} onChange={setSort} options={sortOptions} />
        </StateRow>
        <StateRow label={c.small}>
          <Segmented size="sm" label={c.sortLabel} value={sort} onChange={setSort} options={sortOptions} />
        </StateRow>
      </Specimen>
      <Specimen name="QuantityControl" note={c.quantityNote}>
        <StateRow label={c.normal}>
          <QuantityControl label={c.qtyLabel} value={qty} max={5} onChange={setQty} refusal={c.refusal} decreaseLabel={c.decrease} increaseLabel={c.increase} />
        </StateRow>
        <StateRow label={c.atMax}>
          <QuantityControl label={c.qtyLabel} value={qtyMax} max={3} onChange={setQtyMax} refusal={c.refusal} decreaseLabel={c.decrease} increaseLabel={c.increase} />
        </StateRow>
        <StateRow label={c.soldOut}>
          <QuantityControl label={c.qtyLabel} value={0} min={0} max={0} onChange={() => undefined} decreaseLabel={c.decrease} increaseLabel={c.increase} />
        </StateRow>
      </Specimen>
      <Specimen name="Chip">
        <StateRow label={c.plain}>
          <Chip>{c.chips.carbon}</Chip>
          <Chip>{c.chips.oak}</Chip>
        </StateRow>
        <StateRow label={c.selected}>
          <Chip selected={selected} aria-pressed={selected} onClick={() => setSelected(!selected)}>
            {c.chips.inStock}
          </Chip>
        </StateRow>
        <StateRow label={c.removable}>
          {chips.map((key) => (
            <Chip key={key} selected onRemove={() => setChips(chips.filter((k) => k !== key))} removeLabel={c.removeChip(c.chips[key])}>
              {c.chips[key]}
            </Chip>
          ))}
          {chips.length < CHIPS.length ? (
            <Button variant="ghost" size="sm" onClick={() => setChips(CHIPS)}>
              {c.restore}
            </Button>
          ) : null}
        </StateRow>
      </Specimen>
    </LibSection>
  );
}

export function FeedbackSection() {
  const x = useText(controlsText);
  const fb = x.fb;
  const toast = useToast();
  const now = useMemo(() => clock.now(), []);
  const ends = { running: now + 20 * MIN, warn: now + 3 * MIN, expired: now - 1000 };

  return (
    <LibSection id="feedback" title={fb.title} lead={fb.lead}>
      <Specimen name="Badge">
        <StateRow label={x.common.tones}>
          {TONES.map((tone) => (
            <Badge key={tone} tone={tone}>
              {fb.badge[tone]}
            </Badge>
          ))}
        </StateRow>
      </Specimen>
      <Specimen name="StatusPill">
        <StateRow label={x.common.tones}>
          {TONES.map((tone) => (
            <StatusPill key={tone} tone={tone} label={fb.pill[tone]} />
          ))}
        </StateRow>
        <StateRow label={fb.live}>
          <StatusPill tone="info" label={fb.liveLabel} live />
          <StatusPill tone="accent" label={fb.pill.accent} live />
        </StateRow>
      </Specimen>
      <Specimen name="Tag">
        <StateRow label={fb.tag}>
          {fb.tags.map((tag) => (
            <Tag key={tag}>{tag}</Tag>
          ))}
        </StateRow>
      </Specimen>
      <Specimen name="Banner">
        <StateRow label={fb.withBody} stack>
          {TONES.map((tone) => (
            <Banner key={tone} tone={tone} title={fb.bannerTitles[tone]}>
              {fb.bannerBody}
            </Banner>
          ))}
        </StateRow>
        <StateRow label={fb.titleOnly} stack>
          <Banner tone="info" title={fb.bannerTitles.info} />
        </StateRow>
        <StateRow label={fb.withAction} stack>
          <Banner tone="danger" title={fb.bannerTitles.danger} action={<Button variant="secondary" size="sm">{fb.retry}</Button>}>
            {fb.bannerBody}
          </Banner>
          <Banner tone="warning" title={fb.bannerTitles.warning} action={<Button size="sm">{x.common.keep}</Button>} />
        </StateRow>
      </Specimen>
      <Specimen name="Skeleton" note={fb.skeletonNote} className="md:grid-cols-2 xl:grid-cols-4">
        <StateRow label={fb.lines} stack>
          <Skeleton className="h-4 w-3/4" label={fb.skeletonLabel} />
          <Skeleton className="h-4 w-full" />
          <Skeleton className="h-4 w-1/2" />
        </StateRow>
        <StateRow label={fb.block} stack>
          <Skeleton className="aspect-square w-full rounded-skin" />
        </StateRow>
        <StateRow label={fb.circle}>
          <Skeleton className="size-12 rounded-pill" />
          <Skeleton className="h-4 w-24" />
        </StateRow>
        <StateRow label={fb.card} stack>
          <Skeleton className="aspect-video w-full rounded-skin" />
          <Skeleton className="h-5 w-2/3" />
          <Skeleton className="h-4 w-1/3" />
        </StateRow>
      </Specimen>
      <Specimen name="Progress">
        <StateRow label={x.common.tones} stack>
          {TONES.map((tone) => (
            <Progress key={tone} tone={tone} value={60} label={`${fb.tone[tone]}: ${fb.progressLabel(60)}`} />
          ))}
        </StateRow>
        <StateRow label={fb.values} stack>
          {[0, 35, 100].map((value) => (
            <Progress key={value} value={value} label={fb.progressLabel(value)} />
          ))}
        </StateRow>
      </Specimen>
      <Specimen name="Countdown" note={fb.countdownNote}>
        <StateRow label={fb.running}>
          <Countdown endsAt={ends.running} now={clock.now} label={fb.countdownLabel} expiredLabel={fb.expiredLabel} />
        </StateRow>
        <StateRow label={fb.warn}>
          <Countdown endsAt={ends.warn} now={clock.now} label={fb.countdownLabel} expiredLabel={fb.expiredLabel} />
        </StateRow>
        <StateRow label={fb.expired}>
          <Countdown endsAt={ends.expired} now={clock.now} label={fb.countdownLabel} expiredLabel={fb.expiredLabel} />
        </StateRow>
      </Specimen>
      <Specimen name="formatRemaining" note={fb.formatNote}>
        <StateRow label={fb.formatRemaining}>
          {[35 * MIN, 4 * MIN + 30 * 1000, 59 * 1000, 0].map((ms) => (
            <code key={ms} className="type-mono rounded-sm bg-raised px-2 py-1 text-text">
              {formatRemaining(ms)}
            </code>
          ))}
        </StateRow>
      </Specimen>
      <Specimen name="Avatar">
        <StateRow label={fb.avatar}>
          <Avatar name="Anna Kowalczyk" />
          <Avatar name="Marek Nowak" />
          <Avatar name="Ola" />
        </StateRow>
      </Specimen>
      <Specimen name="Rating">
        <StateRow label={fb.reviews}>
          <Rating value={4.8} count={126} label={fb.ratingLabel('4,8')} />
        </StateRow>
        <StateRow label={fb.noCount}>
          <Rating value={3.5} label={fb.ratingLabel('3,5')} />
          <Rating value={0} label={fb.ratingLabel('0')} />
        </StateRow>
      </Specimen>
      <Specimen name="useToast / ToastProvider" note={fb.toastNote}>
        <StateRow label={x.common.tones}>
          {TONES.map((tone) => (
            <Button key={tone} variant="secondary" size="sm" onClick={() => toast({ ...fb.toasts[tone], tone })}>
              {fb.toastFire(fb.tone[tone])}
            </Button>
          ))}
        </StateRow>
        <StateRow label={fb.withAction}>
          <Button
            size="sm"
            onClick={() =>
              toast({ title: fb.undoTitle, body: fb.undoBody, tone: 'neutral', actionLabel: fb.undo, onAction: () => toast({ title: fb.undone, body: fb.undoBody, tone: 'success' }) })
            }
          >
            {fb.toastWithAction}
          </Button>
        </StateRow>
      </Specimen>
      <Specimen name={fb.toneMaps} note={fb.toneMapsNote}>
        <StateRow label={x.common.tones}>
          {TONES.map((tone) => (
            <span key={tone} className={cx('type-small inline-flex min-h-9 items-center gap-2 rounded-skin border-skin px-3', toneBorder[tone], toneText[tone])}>
              <span aria-hidden="true" className={cx('size-2 rounded-pill', toneDot[tone])} />
              {fb.tone[tone]}
            </span>
          ))}
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
