import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import type { IssueChoice, Order, OrderHistoryEntry, OrdersApi, ReturnRequest, ReturnsApi } from './contract/orders';
import { respond } from './mock/control';
import { ApiError } from './error';
import { seedOrders, seedReturns } from './mock/seed/orders';

interface OrderStore {
  orders: Order[];
  returns: ReturnRequest[];
  seq: number;
}

export const useOrderStore = create<OrderStore>()(
  persist(() => ({ orders: seedOrders(), returns: seedReturns(), seq: 3000 }), { name: 'kovan-orders', version: 2 }),
);

export function resetOrders() {
  useOrderStore.setState({ orders: seedOrders(), returns: seedReturns(), seq: 3000 });
}

export function findOrder(id: string): Order | undefined {
  return useOrderStore.getState().orders.find((o) => o.id === id);
}

export function findReturn(id: string): ReturnRequest | undefined {
  return useOrderStore.getState().returns.find((r) => r.id === id);
}

export function nextOrderId(): string {
  const seq = useOrderStore.getState().seq + 1;
  useOrderStore.setState({ seq });
  return `o-${seq}`;
}

export function putOrder(order: Order) {
  const list = useOrderStore.getState().orders;
  const exists = list.some((o) => o.id === order.id);
  useOrderStore.setState({ orders: exists ? list.map((o) => (o.id === order.id ? order : o)) : [order, ...list] });
}

export function patchOrder(id: string, patch: (order: Order) => Order): Order | undefined {
  const current = findOrder(id);
  if (!current) return undefined;
  const next = patch(current);
  putOrder(next);
  return next;
}

export function withHistory(order: Order, entry: Omit<OrderHistoryEntry, 'at'> & { at?: number }): Order {
  return { ...order, history: [...order.history, { at: entry.at ?? Date.now(), label: entry.label, technical: entry.technical }] };
}

export function putReturn(request: ReturnRequest) {
  const list = useOrderStore.getState().returns;
  const exists = list.some((r) => r.id === request.id);
  useOrderStore.setState({ returns: exists ? list.map((r) => (r.id === request.id ? request : r)) : [request, ...list] });
}

function visibleTo(order: Order, customer_id: string) {
  if (order.customer_id === customer_id) return true;
  return customer_id === 'c-marek' && order.company_id === 'co-bistro';
}

function resolve(order: Order, choice: IssueChoice): Order {
  const now = Date.now();
  if (order.issue === 'out_of_stock_after_payment' && choice === 'refund') {
    const missing = order.lines.filter((l) => l.unavailable).reduce((s, l) => s + l.unit_price * l.quantity, 0);
    return withHistory({ ...order, issue: 'refund_in_progress', issue_choice: choice, totals: { ...order.totals, amount_refunded: order.totals.amount_refunded + missing } }, { at: now, label: { en: 'You chose a refund for the missing item', pl: 'Wybrano zwrot pieniędzy za brakujący produkt' }, technical: 'payment.refund_created' });
  }
  if (order.issue === 'out_of_stock_after_payment' && choice === 'wait') {
    return withHistory({ ...order, issue_choice: choice }, { at: now, label: { en: 'You chose to wait for the next batch', pl: 'Wybrano czekanie na następną partię' }, technical: 'erp.backorder_created' });
  }
  if (order.issue === 'amount_mismatch' && choice === 'pay_rest') {
    return withHistory({ ...order, state: 'paid', issue: undefined, issue_choice: choice, totals: { ...order.totals, amount_paid: order.totals.amount_due }, payment: { ...order.payment, confirmed_at: now } }, { at: now, label: { en: 'The remaining amount arrived, order paid', pl: 'Dopłata dotarła, zamówienie opłacone' }, technical: 'order.paid' });
  }
  if (choice === 'cancel') {
    return withHistory({ ...order, state: order.totals.amount_paid > 0 ? 'refunded' : 'cancelled', issue: undefined, issue_choice: choice, shipment: { ...order.shipment, state: 'cancelled' }, totals: { ...order.totals, amount_refunded: order.totals.amount_paid } }, { at: now, label: { en: 'Order cancelled at your request, money returned', pl: 'Zamówienie anulowane na twoją prośbę, pieniądze zwrócone' }, technical: 'payment.refund_created' });
  }
  throw new ApiError('Invalid', `Choice ${choice} does not apply to order ${order.id}`);
}

export const orders: OrdersApi = {
  list: (customer_id) =>
    respond(
      () =>
        useOrderStore
          .getState()
          .orders.filter((o) => visibleTo(o, customer_id))
          .sort((a, b) => b.placed_at - a.placed_at),
      [],
    ),
  get: (id) =>
    respond(() => {
      const order = findOrder(id);
      if (!order) throw new ApiError('NotFound', `No order ${id}`);
      return order;
    }),
  resolveIssue: (id, choice) =>
    respond(() => {
      const order = findOrder(id);
      if (!order) throw new ApiError('NotFound', `No order ${id}`);
      const next = resolve(order, choice);
      putOrder(next);
      return next;
    }),
};

export const returnsApi: ReturnsApi = {
  create: (input) =>
    respond(() => {
      const order = findOrder(input.order_id);
      if (!order) throw new ApiError('NotFound', `No order ${input.order_id}`);
      if (input.lines.length === 0) throw new ApiError('Invalid', 'Choose at least one item to return');
      const now = Date.now();
      const refund_amount = input.lines.reduce((sum, l) => sum + (order.lines.find((x) => x.product_id === l.product_id)?.unit_price ?? 0) * l.quantity, 0);
      const id = `r-${600 + useOrderStore.getState().returns.length}`;
      const request: ReturnRequest = {
        id,
        order_id: order.id,
        lines: input.lines,
        reason: input.reason,
        state: 'label_sent',
        refund_amount,
        created_at: now,
        history: [
          { at: now, label: { en: 'Return requested', pl: 'Zgłoszono zwrot' }, technical: 'return.requested' },
          { at: now + 1000, label: { en: 'Return label sent to your email', pl: 'Etykieta zwrotna wysłana na e-mail' }, technical: 'return.label_sent' },
        ],
      };
      putReturn(request);
      putOrder(withHistory({ ...order, return_id: id }, { at: now, label: { en: 'Return requested', pl: 'Zgłoszono zwrot' }, technical: 'return.requested' }));
      return request;
    }),
  get: (id) =>
    respond(() => {
      const found = findReturn(id);
      if (!found) throw new ApiError('NotFound', `No return ${id}`);
      return found;
    }),
  list: (customer_id) =>
    respond(() => {
      const mine = new Set(useOrderStore.getState().orders.filter((o) => visibleTo(o, customer_id)).map((o) => o.id));
      return useOrderStore.getState().returns.filter((r) => mine.has(r.order_id));
    }, []),
};
