import { DiffRow } from '@kovan/ds/components/Platform';
import type { DiffKind } from '@kovan/ds/components/Platform';
import { ChatCard } from '@kovan/ds/components/AgentChat';
import { Button } from '@kovan/ds/components/Button';
import { Badge, StatusPill } from '@kovan/ds/components/Feedback';
import { Icon } from '@kovan/ds/icons';
import type { Lang } from '../../api/contract/catalog';
import { findVariantSync } from '../../api/catalog';
import { useCart } from '../../state/cart';
import type { CartItem } from '../../state/cart';
import { logAction, updateAttachment } from '../../state/chat';
import type { ChatAttachment } from '../../state/chat';
import { emit } from '../../state/hood';
import { useT, useText } from '../../i18n';
import { agentText } from '../../i18n/agent';
import { agentChatText, chatReplies, moneyText } from '../../i18n/agentChat';

type Diff = Extract<ChatAttachment, { kind: 'cart-diff' }>;

interface Line {
  family_id: string;
  name: string;
  detail: string;
  amount: number;
  item: CartItem;
}

function describe(item: CartItem, lang: Lang): Line | undefined {
  const found = findVariantSync(item.product_id);
  if (!found) return undefined;
  const { family, variant } = found;
  const detail = family.axes
    .map((axis) => axis.options.find((o) => o.value === variant.options[axis.id])?.label[lang])
    .filter((x): x is string => Boolean(x))
    .join(', ');
  return { family_id: family.id, name: family.name[lang], detail, amount: variant.price * item.quantity, item };
}

export function cartTotal(items: CartItem[]): number {
  return items.reduce((sum, item) => sum + (findVariantSync(item.product_id)?.variant.price ?? 0) * item.quantity, 0);
}

interface Row {
  kind: DiffKind | 'kept';
  label: string;
  before?: string;
  after?: string;
}

function diffRows(before: Line[], after: Line[], money: (n: number) => string): Row[] {
  const piece = (l: Line) => [l.item.quantity > 1 ? `${l.item.quantity} ×` : '', l.detail, money(l.amount)].filter(Boolean).join(' ');
  const rows: Row[] = [];
  for (const next of after) {
    const prev = before.find((b) => b.family_id === next.family_id);
    if (!prev) rows.push({ kind: 'added', label: next.name, after: piece(next) });
    else if (prev.item.product_id === next.item.product_id && prev.item.quantity === next.item.quantity) rows.push({ kind: 'kept', label: next.name, after: piece(next) });
    else rows.push({ kind: 'changed', label: next.name, before: piece(prev), after: piece(next) });
  }
  for (const prev of before) {
    if (!after.some((a) => a.family_id === prev.family_id)) rows.push({ kind: 'removed', label: prev.name, before: piece(prev) });
  }
  return rows;
}

export function CartDiff({ messageId, diff }: { messageId: string; diff: Diff }) {
  const { lang, money, pick } = useT();
  const d = useText(agentText).chat.diff;
  const x = useText(agentChatText);
  const before = diff.before.map((i) => describe(i, lang)).filter((l): l is Line => Boolean(l));
  const after = diff.after.map((i) => describe(i, lang)).filter((l): l is Line => Boolean(l));
  const rows = diffRows(before, after, money);
  const changes = rows.filter((r): r is Row & { kind: DiffKind } => r.kind !== 'kept');
  const kept = rows.filter((r) => r.kind === 'kept');
  const beforeTotal = cartTotal(diff.before);
  const afterTotal = cartTotal(diff.after);
  const within = afterTotal <= diff.budget;
  const kindLabel: Record<DiffKind, string> = { added: d.added, removed: d.removed, changed: d.changed };

  const accept = () => {
    const previous = useCart.getState().items;
    useCart.getState().replace(diff.after);
    updateAttachment(messageId, { status: 'accepted' });
    emit({
      name: 'agent.cart_replaced',
      plain: { en: 'The customer accepted the cart the assistant proposed', pl: 'Klient przyjął koszyk zaproponowany przez asystenta' },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { items: diff.after, total: afterTotal, budget: diff.budget, confirmed_by: 'customer' },
      proposed: true,
    });
    logAction(chatReplies.kitAcceptedLog(moneyText(afterTotal)), () => {
      useCart.getState().replace(previous);
      updateAttachment(messageId, { status: 'undone' });
      emit({
        name: 'agent.cart_restored',
        plain: { en: 'The earlier cart is back', pl: 'Wrócił poprzedni koszyk' },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { items: previous },
        proposed: true,
      });
    });
  };

  const reject = () => updateAttachment(messageId, { status: 'rejected' });

  const statusLine =
    diff.status === 'accepted' ? (
      <StatusPill tone="success" label={d.accepted} />
    ) : diff.status === 'rejected' ? (
      <StatusPill tone="neutral" label={d.rejected} />
    ) : diff.status === 'undone' ? (
      <StatusPill tone="info" label={d.undone} />
    ) : null;

  return (
    <ChatCard
      title={d.title}
      icon="cart"
      badge={diff.status === 'proposed' ? <Badge tone="accent">{x.proposed}</Badge> : null}
      actions={
        diff.status === 'proposed' ? (
          <>
            <Button size="sm" onClick={accept} disabled={changes.length === 0} iconStart={<Icon name="check" size="sm" aria-hidden="true" />}>
              {d.accept}
            </Button>
            <Button size="sm" variant="ghost" onClick={reject}>
              {d.reject}
            </Button>
          </>
        ) : (
          statusLine
        )
      }
    >
      {changes.length > 0 ? (
        <ul aria-label={d.title}>
          {changes.map((r) => (
            <DiffRow key={`${r.kind}-${r.label}`} kind={r.kind} kindLabel={kindLabel[r.kind]} label={r.label} before={r.before} after={r.after} />
          ))}
        </ul>
      ) : (
        <p className="type-small text-muted">{x.sameCart}</p>
      )}
      {kept.length > 0 ? (
        <p className="type-caption text-muted">
          {x.kept}: {kept.map((r) => r.label).join(', ')}
        </p>
      ) : null}
      <dl className="grid grid-cols-3 gap-2 border-t border-line pt-2 type-small">
        <div>
          <dt className="type-caption text-muted">{d.before}</dt>
          <dd className="tabular-nums">{money(beforeTotal)}</dd>
        </div>
        <div>
          <dt className="type-caption text-muted">{d.after}</dt>
          <dd className="font-semibold tabular-nums">{money(afterTotal)}</dd>
        </div>
        <div>
          <dt className="type-caption text-muted">{d.budget}</dt>
          <dd className={within ? 'tabular-nums text-success' : 'tabular-nums text-danger'}>
            {money(diff.budget)} <span className="sr-only">{within ? x.within : x.over}</span>
          </dd>
        </div>
      </dl>
      {diff.notes.length > 0 ? (
        <ul className="flex list-disc flex-col gap-1 pl-5 type-caption text-muted">
          {diff.notes.map((note) => (
            <li key={note.en}>{pick(note)}</li>
          ))}
        </ul>
      ) : null}
    </ChatCard>
  );
}
