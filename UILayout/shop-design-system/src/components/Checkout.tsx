import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { motion, useReducedMotion } from 'motion/react';
import { Icon } from '../icons';
import { cx } from '../lib/cx';
import { Input } from './Field';
import { Progress, formatRemaining } from './Feedback';

export type StepState = 'done' | 'current' | 'coming';

export interface CheckoutStep {
  id: string;
  label: string;
  state: StepState;
  node?: ReactNode;
}

export function CheckoutSteps({ label, steps }: { label: string; steps: CheckoutStep[] }) {
  return (
    <nav aria-label={label}>
      <ol className="flex items-center gap-1 sm:gap-2">
        {steps.map((step, index) => (
          <li
            key={step.id}
            aria-current={step.state === 'current' ? 'step' : undefined}
            className="flex min-w-0 flex-1 items-center gap-1 sm:gap-2"
          >
            <span
              aria-hidden="true"
              className={cx(
                'type-caption flex size-6 shrink-0 items-center justify-center rounded-pill border-skin tabular-nums transition motion-heat duration-base sm:size-7',
                step.state === 'done' && 'border-accent bg-accent text-on-accent',
                step.state === 'current' && 'border-accent text-accent shadow-glow',
                step.state === 'coming' && 'border-line text-muted',
              )}
            >
              {step.state === 'done' ? <Icon name="check" size="sm" /> : index + 1}
            </span>
            <span
              className={cx(
                'type-caption min-w-0 truncate sm:type-small',
                step.state === 'current' ? 'font-semibold text-text' : step.state === 'done' ? 'text-text' : 'text-muted',
              )}
            >
              {step.node ?? step.label}
            </span>
            {index < steps.length - 1 ? (
              <span aria-hidden="true" className={cx('hidden h-px min-w-4 flex-1 md:block', step.state === 'done' ? 'bg-accent' : 'bg-line')} />
            ) : null}
          </li>
        ))}
      </ol>
    </nav>
  );
}

type Bucket = 0 | 1 | 2 | 3;

function bucketOf(remaining: number): Bucket {
  if (remaining <= 0) return 3;
  if (remaining <= 60_000) return 2;
  if (remaining <= 300_000) return 1;
  return 0;
}

export interface ReservationBarProps {
  endsAt: number;
  startedAt: number;
  now: () => number;
  label: string;
  text: (remaining: string) => string;
  expiredLabel: string;
  warnUnderMs?: number;
  onExpire?: () => void;
  warnSlot?: ReactNode;
}

export function ReservationBar({ endsAt, startedAt, now, label, text, expiredLabel, warnUnderMs = 300_000, onExpire, warnSlot }: ReservationBarProps) {
  const [remaining, setRemaining] = useState(() => endsAt - now());
  const [announcement, setAnnouncement] = useState('');
  const expireRef = useRef(onExpire);
  const firedRef = useRef(false);
  const bucketRef = useRef<Bucket>(bucketOf(endsAt - now()));

  useEffect(() => {
    expireRef.current = onExpire;
  }, [onExpire]);

  useEffect(() => {
    firedRef.current = false;
    const tick = () => setRemaining(endsAt - now());
    tick();
    const id = window.setInterval(tick, 1000);
    return () => window.clearInterval(id);
  }, [endsAt, now]);

  const expired = remaining <= 0;
  const bucket = bucketOf(remaining);

  useEffect(() => {
    if (bucket <= bucketRef.current) {
      bucketRef.current = bucket;
      return;
    }
    bucketRef.current = bucket;
    if (bucket === 3) setAnnouncement(expiredLabel);
    else if (bucket === 2) setAnnouncement(text(formatRemaining(60_000)));
    else if (bucket === 1) setAnnouncement(text(formatRemaining(300_000)));
  }, [bucket, expiredLabel, text]);

  useEffect(() => {
    if (expired && !firedRef.current) {
      firedRef.current = true;
      expireRef.current?.();
    }
  }, [expired]);

  const total = Math.max(1, endsAt - startedAt);
  const used = Math.min(total, Math.max(0, total - remaining));
  const warn = !expired && remaining < warnUnderMs;
  const shown = expired ? expiredLabel : formatRemaining(remaining);

  return (
    <section
      aria-label={label}
      className={cx(
        'flex flex-col gap-3 rounded-skin border-skin bg-surface p-4 transition motion-cool duration-slow',
        expired ? 'border-danger' : warn ? 'border-warning' : 'border-line',
      )}
    >
      <div className="flex items-center gap-3">
        <Icon name={expired ? 'error' : warn ? 'alert' : 'flame'} size="sm" className={expired ? 'text-danger' : warn ? 'text-warning' : 'text-accent'} />
        <p className="type-small min-w-0 flex-1">{expired ? expiredLabel : text(shown)}</p>
        <span
          role="timer"
          aria-label={label}
          className={cx('type-mono tabular-nums', expired ? 'text-danger' : warn ? 'text-warning' : 'text-muted')}
        >
          {shown}
        </span>
      </div>
      <Progress value={used} max={total} label={label} tone={expired ? 'danger' : warn ? 'warning' : 'accent'} className="h-1" />
      {warn && warnSlot ? <div>{warnSlot}</div> : null}
      <p aria-live="polite" aria-atomic="true" className="sr-only">
        {announcement}
      </p>
    </section>
  );
}

export type AddressField = 'name' | 'line1' | 'line2' | 'postcode' | 'city' | 'phone' | 'company' | 'vat_id';
export type AddressValue = Record<AddressField, string>;

const fieldMeta: Record<AddressField, { auto: string; inputMode?: 'numeric' | 'tel' | 'text'; type?: string; optional?: boolean }> = {
  name: { auto: 'name' },
  company: { auto: 'organization' },
  vat_id: { auto: 'off', inputMode: 'numeric' },
  line1: { auto: 'address-line1' },
  line2: { auto: 'address-line2', optional: true },
  postcode: { auto: 'postal-code', inputMode: 'numeric' },
  city: { auto: 'address-level2' },
  phone: { auto: 'tel', inputMode: 'tel', type: 'tel' },
};

export interface AddressFormProps {
  idPrefix: string;
  value: AddressValue;
  errors: Partial<Record<AddressField, string>>;
  onChange: (field: AddressField, value: string) => void;
  onBlur?: (field: AddressField) => void;
  labels: Record<AddressField, string> & { hints?: Partial<Record<AddressField, string>> };
  business?: boolean;
  legend: string;
}

export function AddressForm({ idPrefix, value, errors, onChange, onBlur, labels, business = false, legend }: AddressFormProps) {
  const field = (name: AddressField, className?: string) => {
    const meta = fieldMeta[name];
    const auto = meta.auto === 'off' ? 'off' : `section-${idPrefix} ${meta.auto}`;
    return (
      <Input
        key={name}
        id={`${idPrefix}-${name}`}
        name={name}
        label={labels[name]}
        hint={labels.hints?.[name]}
        error={errors[name]}
        value={value[name]}
        autoComplete={auto}
        inputMode={meta.inputMode}
        type={meta.type ?? 'text'}
        aria-required={meta.optional ? undefined : true}
        onChange={(e) => onChange(name, e.target.value)}
        onBlur={onBlur ? () => onBlur(name) : undefined}
        className={className}
      />
    );
  };
  return (
    <fieldset className="flex min-w-0 flex-col gap-4">
      <legend className="type-title mb-2">{legend}</legend>
      {field('name')}
      {business ? (
        <div className="grid gap-4 md:grid-cols-2">
          {field('company')}
          {field('vat_id')}
        </div>
      ) : null}
      {field('line1')}
      {field('line2')}
      <div className="grid grid-cols-3 gap-4">
        {field('postcode', 'col-span-3 sm:col-span-1')}
        {field('city', 'col-span-3 sm:col-span-2')}
      </div>
      {field('phone')}
    </fieldset>
  );
}

export type SealState = 'waiting' | 'confirmed' | 'failed';

export function ConfirmSeal({ state, label }: { state: SealState; label: string }) {
  const reduce = useReducedMotion();
  const ring = state === 'failed' ? 'stroke-danger' : 'stroke-accent';
  return (
    <div role="status" aria-live="polite" className="flex flex-col items-center gap-4 text-center">
      <div aria-hidden="true" className="relative size-32">
        <svg viewBox="0 0 120 120" className="size-full">
          <circle cx="60" cy="60" r="52" className="fill-none stroke-line" strokeWidth="4" />
          {state === 'waiting' ? (
            <motion.circle
              cx="60"
              cy="60"
              r="52"
              className={cx('fill-none', ring)}
              strokeWidth="4"
              strokeLinecap="round"
              strokeDasharray="80 247"
              style={{ transformOrigin: '60px 60px' }}
              animate={reduce ? undefined : { rotate: 360, opacity: [0.55, 1, 0.55] }}
              transition={reduce ? undefined : { rotate: { duration: 2.4, ease: 'linear', repeat: Infinity }, opacity: { duration: 1.8, repeat: Infinity } }}
            />
          ) : (
            <circle cx="60" cy="60" r="52" className={cx('fill-none', ring)} strokeWidth="4" />
          )}
          {state === 'confirmed' ? (
            <motion.g
              style={{ transformOrigin: '60px 60px' }}
              initial={reduce ? false : { scale: 1.5, opacity: 0 }}
              animate={{ scale: 1, opacity: 1 }}
              transition={{ type: 'spring', stiffness: 520, damping: 22 }}
            >
              <circle cx="60" cy="60" r="42" className="fill-accent" />
              <circle cx="60" cy="60" r="36" className="fill-none stroke-on-accent" strokeWidth="1.5" strokeDasharray="3 4" />
              <motion.path
                d="M43 61 l12 12 l23 -26"
                className="fill-none stroke-on-accent"
                strokeWidth="6"
                strokeLinecap="round"
                strokeLinejoin="round"
                initial={reduce ? false : { pathLength: 0 }}
                animate={{ pathLength: 1 }}
                transition={{ delay: reduce ? 0 : 0.2, duration: 0.35 }}
              />
            </motion.g>
          ) : null}
          {state === 'failed' ? (
            <g className="stroke-danger" strokeWidth="6" strokeLinecap="round">
              <line x1="60" y1="38" x2="60" y2="68" />
              <line x1="60" y1="82" x2="60" y2="83" />
            </g>
          ) : null}
        </svg>
        {state === 'waiting' && !reduce ? (
          <motion.span
            className="absolute inset-4 rounded-pill bg-accent"
            animate={{ opacity: [0.04, 0.16, 0.04] }}
            transition={{ duration: 1.8, repeat: Infinity }}
          />
        ) : null}
      </div>
      <p className={cx('type-body-lg max-w-prose', state === 'failed' ? 'text-danger' : 'text-text')}>{label}</p>
    </div>
  );
}

export function ProviderFrame({ brand, notice, children, footer }: { brand: string; notice: string; children: ReactNode; footer?: ReactNode }) {
  return (
    <div className="flex min-h-screen flex-col bg-raised text-text">
      <p role="note" className="type-small flex items-center justify-center gap-2 border-b-hairline border-line bg-surface px-4 py-2 text-center text-muted">
        <Icon name="info" size="sm" />
        {notice}
      </p>
      <main className="flex flex-1 items-start justify-center px-4 py-10 md:items-center">
        <div className="flex w-full max-w-md flex-col gap-6 rounded-md border-hairline border-line bg-surface p-6 shadow-2 md:p-8">
          <div className="flex items-center gap-2 border-b-hairline border-line pb-4">
            <Icon name="card" size="sm" className="text-muted" />
            <span className="type-title">{brand}</span>
          </div>
          {children}
          {footer ? <div className="type-caption border-t-hairline border-line pt-4 text-muted">{footer}</div> : null}
        </div>
      </main>
    </div>
  );
}
