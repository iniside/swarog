import { useId, useState } from 'react';
import type { FormEvent } from 'react';
import { Link, useSearchParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input, Select, Textarea } from '@kovan/ds/components/Field';
import { MapFrame } from '@kovan/ds/components/Commerce';
import { Article, Panel } from '@kovan/ds/components/Business';
import { Mail, Phone } from 'lucide-react';
import { help } from '../../api/help';
import { MESSAGE_MAX, MESSAGE_MIN } from '../../api/contract/help';
import type { ContactInfo, ContactReceipt, ContactTopic } from '../../api/contract/help';
import { StateView } from '../../app/StateView';
import { useT, useText } from '../../i18n';
import { helpText } from '../../i18n/help';
import { useAsync } from '../../lib/useAsync';

type FieldName = 'name' | 'email' | 'orderNumber' | 'message';

interface FormValues {
  name: string;
  email: string;
  topic: ContactTopic;
  orderNumber: string;
  message: string;
}

const blank: FormValues = { name: '', email: '', topic: 'order', orderNumber: '', message: '' };
const order: FieldName[] = ['name', 'email', 'orderNumber', 'message'];
const topics: ContactTopic[] = ['order', 'product', 'sharpening', 'business', 'other'];

export function Contact() {
  const x = useText(helpText).contact;
  const [params, setParams] = useSearchParams();
  const [receipt, setReceipt] = useState<ContactReceipt | undefined>();
  const info = useAsync(() => help.contact(), []);
  const sent = params.get('sent') === '1';

  const reset = () => {
    setReceipt(undefined);
    setParams({}, { replace: true });
  };

  return (
    <Article
      eyebrow={x.eyebrow}
      title={x.title}
      lead={x.lead}
      aside={
        <StateView state={info} reload={info.reload} skeleton={<InfoSkeleton />}>
          {(data) => <ContactAside info={data} />}
        </StateView>
      }
    >
      {sent ? (
        <SentPanel receipt={receipt} onAnother={reset} />
      ) : (
        <ContactForm
          onSent={(r) => {
            setReceipt(r);
            setParams({ sent: '1' }, { replace: true });
          }}
        />
      )}
    </Article>
  );
}

function validate(values: FormValues, x: (typeof helpText)['en']['contact']): Partial<Record<FieldName, string>> {
  const errors: Partial<Record<FieldName, string>> = {};
  if (values.name.trim().length < 2) errors.name = x.errors.name;
  const email = values.email.trim();
  if (!email) errors.email = x.errors.email;
  else if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) errors.email = x.errors.emailFormat;
  const num = values.orderNumber.trim();
  if (num && !/^(kv-?)?\d{4}$/i.test(num)) errors.orderNumber = x.errors.order;
  const len = values.message.trim().length;
  if (len < MESSAGE_MIN) errors.message = x.errors.messageShort(MESSAGE_MIN);
  else if (values.message.length > MESSAGE_MAX) errors.message = x.errors.messageLong(MESSAGE_MAX);
  return errors;
}

function ContactForm({ onSent }: { onSent: (receipt: ContactReceipt) => void }) {
  const x = useText(helpText).contact;
  const base = useId();
  const [values, setValues] = useState<FormValues>(blank);
  const [touched, setTouched] = useState<Partial<Record<FieldName, boolean>>>({});
  const [submitted, setSubmitted] = useState(false);
  const [sending, setSending] = useState(false);
  const [failed, setFailed] = useState(false);
  const errors = validate(values, x);
  const shown = (f: FieldName) => (submitted || touched[f] ? errors[f] : undefined);
  const id = (f: FieldName | 'topic') => `${base}-${f}`;
  const set = <K extends keyof FormValues>(key: K, value: FormValues[K]) => setValues((v) => ({ ...v, [key]: value }));
  const blur = (f: FieldName) => () => setTouched((t) => ({ ...t, [f]: true }));
  const hasErrors = order.some((f) => errors[f]);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setSubmitted(true);
    setFailed(false);
    const first = order.find((f) => errors[f]);
    if (first) {
      document.getElementById(id(first))?.focus();
      return;
    }
    setSending(true);
    try {
      const receipt = await help.send({
        name: values.name.trim(),
        email: values.email.trim(),
        topic: values.topic,
        orderNumber: values.orderNumber.trim() || undefined,
        message: values.message.trim(),
      });
      onSent(receipt);
    } catch {
      setFailed(true);
    } finally {
      setSending(false);
    }
  };

  return (
    <Panel title={x.formTitle}>
      <p className="type-small text-muted">{x.demoNote}</p>
      <form noValidate onSubmit={submit} className="flex flex-col gap-5" aria-describedby={submitted && hasErrors ? `${base}-summary` : undefined}>
        <div aria-live="polite">
          {submitted && hasErrors ? (
            <p id={`${base}-summary`} className="type-small font-semibold text-danger">
              {x.summary}
            </p>
          ) : null}
          {failed ? (
            <Banner tone="danger" title={x.failTitle}>
              {x.failBody}
            </Banner>
          ) : null}
        </div>
        <div className="grid gap-5 md:grid-cols-2">
          <Input id={id('name')} label={x.name} autoComplete="name" value={values.name} error={shown('name')} onChange={(e) => set('name', e.target.value)} onBlur={blur('name')} />
          <Input id={id('email')} type="email" label={x.email} hint={x.emailHint} autoComplete="email" value={values.email} error={shown('email')} onChange={(e) => set('email', e.target.value)} onBlur={blur('email')} />
          <Select id={id('topic')} label={x.topic} value={values.topic} onChange={(e) => set('topic', e.target.value as ContactTopic)} options={topics.map((t) => ({ value: t, label: x.topics[t] }))} />
          <Input id={id('orderNumber')} label={x.order} hint={x.orderHint} value={values.orderNumber} error={shown('orderNumber')} onChange={(e) => set('orderNumber', e.target.value)} onBlur={blur('orderNumber')} />
        </div>
        <Textarea
          id={id('message')}
          label={x.message}
          rows={7}
          value={values.message}
          hint={x.count(values.message.length, MESSAGE_MAX)}
          error={shown('message')}
          onChange={(e) => set('message', e.target.value)}
          onBlur={blur('message')}
        />
        <div>
          <Button type="submit" size="lg" loading={sending}>
            {sending ? x.sending : x.send}
          </Button>
        </div>
      </form>
    </Panel>
  );
}

function SentPanel({ receipt, onAnother }: { receipt?: ContactReceipt; onAnother: () => void }) {
  const x = useText(helpText).contact;
  const { date } = useT();
  return (
    <div role="status" className="flex flex-col gap-6">
      <Banner tone="success" title={x.sentTitle}>
        {x.sentBody}
      </Banner>
      {receipt ? (
        <p className="flex flex-wrap gap-x-3 type-small">
          <span className="text-muted">{x.reference}</span>
          <span className="type-mono">{receipt.reference}</span>
          <span className="text-muted">{date(receipt.receivedAt)}</span>
        </p>
      ) : null}
      <div className="flex flex-wrap gap-3">
        <Button variant="secondary" onClick={onAnother}>
          {x.another}
        </Button>
        <Link to="/" className={buttonClass({ variant: 'ghost' })}>
          {x.browse}
        </Link>
      </div>
    </div>
  );
}

function ContactAside({ info }: { info: ContactInfo }) {
  const x = useText(helpText).contact;
  const { pick } = useT();
  return (
    <>
      <Panel title={x.visitTitle}>
        <MapFrame label={x.map} pins={[{ id: 'forge', x: info.pin.x, y: info.pin.y, label: x.pin }]} selected="forge" />
        <address className="flex flex-col not-italic">
          <span className="font-semibold">{info.name}</span>
          <span>{info.street}</span>
          <span>{info.city}</span>
          <span>{pick(info.country)}</span>
        </address>
        <ul className="flex flex-col gap-1">
          <li>
            <a href={`tel:${info.phone}`} aria-label={x.callAria(info.phoneDisplay)} className="focus-ring inline-flex min-h-11 items-center gap-3 rounded-sm hover:text-accent">
              <Phone aria-hidden="true" className="size-5 text-muted" />
              {info.phoneDisplay}
            </a>
          </li>
          <li>
            <a href={`mailto:${info.email}`} aria-label={x.mailAria(info.email)} className="focus-ring inline-flex min-h-11 items-center gap-3 rounded-sm hover:text-accent">
              <Mail aria-hidden="true" className="size-5 text-muted" />
              {info.email}
            </a>
          </li>
        </ul>
      </Panel>
      <Panel title={x.hoursTitle}>
        <dl className="flex flex-col gap-2">
          {info.hours.map((h) => (
            <div key={h.days.en} className="flex flex-wrap justify-between gap-x-4 border-b border-line pb-2 last:border-b-0">
              <dt className="font-semibold">{pick(h.days)}</dt>
              <dd className="text-muted">{pick(h.hours)}</dd>
            </div>
          ))}
        </dl>
        <p className="type-small text-muted">{pick(info.note)}</p>
      </Panel>
      <Panel title={x.faqTitle}>
        <p className="text-muted">{x.faqBody}</p>
        <Link to="/faq" className={buttonClass({ variant: 'secondary' })}>
          {x.faqLink}
        </Link>
      </Panel>
    </>
  );
}

function InfoSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-6">
      <Skeleton className="aspect-video w-full" />
      <Skeleton className="h-5 w-2/3" />
      <Skeleton className="h-5 w-1/2" />
      <Skeleton className="h-32 w-full" />
    </div>
  );
}
