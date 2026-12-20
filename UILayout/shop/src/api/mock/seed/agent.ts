import type { AgentAccount, AgentActivity, ApprovalRequest, MyAgentView } from '../../contract/agent';
import type { Text } from '../../contract/catalog';
import { families } from './catalog';

const t = (en: string, pl: string): Text => ({ en, pl });
const MIN = 60 * 1000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

export const AGENT_ORDER_ID = 'o-1013';

export function priceOf(product_id: string): number {
  for (const family of families) {
    const variant = family.variants.find((v) => v.product_id === product_id);
    if (variant) return variant.price;
  }
  return 0;
}

const total = (lines: { product_id: string; quantity: number }[]) => lines.reduce((sum, l) => sum + priceOf(l.product_id) * l.quantity, 0);

export function seedAccount(now: number): AgentAccount {
  return {
    id: 'ag-anna-1',
    name: 'Kitchen helper',
    key_prefix: 'kvn_demo_7QX2',
    created_at: now - 19 * DAY,
    last_call_at: now - 4 * MIN,
    status: 'active',
    spent_this_month: total([{ product_id: 'paring-90-oak', quantity: 1 }, { product_id: 'care-oil-50', quantity: 1 }]),
    limits: {
      monthly_budget: 120000,
      per_order_limit: 80000,
      categories: ['knives', 'pans', 'home'],
      approval_required: true,
      approval_above: 30000,
    },
  };
}

export function seedApprovals(now: number): ApprovalRequest[] {
  const first = [
    { product_id: 'santoku-165-oak', quantity: 1 },
    { product_id: 'care-oil-100', quantity: 1 },
  ];
  const second = [{ product_id: 'bread-240-oak', quantity: 1 }];
  return [
    {
      id: 'ap-1',
      created_at: now - 25 * MIN,
      lines: first,
      total: total(first),
      why: t(
        'You asked for a knife for vegetables before the holidays. The santoku has the flattest edge for push cuts, and you are out of care oil.',
        'Na twoją prośbę: nóż do warzyw przed świętami. Santoku ma najbardziej płaską krawędź do cięcia pchanego, a olej do pielęgnacji już się skończył.',
      ),
      state: 'pending',
    },
    {
      id: 'ap-2',
      created_at: now - 3 * HOUR,
      lines: second,
      total: total(second),
      why: t(
        'The bread knife is 15% off until Sunday and it is on your wishlist for sourdough.',
        'Nóż do chleba jest 15% taniej do niedzieli i jest na twojej liście życzeń, do chleba na zakwasie.',
      ),
      state: 'pending',
    },
  ];
}

type Row = [number, AgentActivity['kind'], string, string, { family_id?: string; order_id?: string; amount?: number }?];

export function seedActivity(now: number): AgentActivity[] {
  const rows: Row[] = [
    [4 * MIN, 'searched', 'Searched for "knife for vegetables, small board"', 'Wyszukał „nóż do warzyw, mała deska”'],
    [9 * MIN, 'compared', 'Compared Santoku 165 with Chef knife 210 on length and weight', 'Porównał Santoku 165 z Nożem szefa 210 pod kątem długości i wagi', { family_id: 'santoku-165' }],
    [25 * MIN, 'proposed', 'Proposed a purchase and asked for your approval', 'Zaproponował zakup i poprosił o twoją zgodę', { family_id: 'santoku-165', amount: total([{ product_id: 'santoku-165-oak', quantity: 1 }, { product_id: 'care-oil-100', quantity: 1 }]) }],
    [2 * HOUR, 'refused_limit', 'Tried to add the Splitting axe; refused, axes are not an allowed category', 'Próbował dodać Siekierę rozłupującą; odmowa, siekiery nie są dozwoloną kategorią', { family_id: 'axe-splitting' }],
    [3 * HOUR, 'proposed', 'Proposed the Bread knife 240 on sale and asked for your approval', 'Zaproponował przeceniony Nóż do chleba 240 i poprosił o zgodę', { family_id: 'bread-240', amount: total([{ product_id: 'bread-240-oak', quantity: 1 }]) }],
    [3 * HOUR + 6 * MIN, 'searched', 'Checked the price history of the Bread knife 240', 'Sprawdził historię ceny Noża do chleba 240', { family_id: 'bread-240' }],
    [1 * DAY, 'refused_limit', 'Proposed a cleaver and a 32 cm pan for 1 109 zł; refused, over the 800 zł per-order limit', 'Zaproponował tasak i patelnię 32 cm za 1109 zł; odmowa, ponad limit 800 zł na zamówienie', { family_id: 'cleaver-180', amount: 110900 }],
    [1 * DAY + 20 * MIN, 'compared', 'Compared three pans on weight and heat sources', 'Porównał trzy patelnie pod kątem wagi i źródeł ciepła', { family_id: 'pan-carbon' }],
    [2 * DAY, 'placed_order', 'Order placed after your approval; paid by BLIK', 'Zamówienie złożone po twojej zgodzie; zapłacono BLIK-iem', { order_id: AGENT_ORDER_ID, amount: total([{ product_id: 'paring-90-oak', quantity: 1 }, { product_id: 'care-oil-50', quantity: 1 }]) }],
    [2 * DAY + 5 * MIN, 'approved', 'You approved the paring knife and care oil', 'Zatwierdzono nóż do obierania i olej', { family_id: 'paring-90' }],
    [2 * DAY + 40 * MIN, 'added_to_cart', 'Added Paring knife 90 to a proposed cart', 'Dodał Nóż do obierania 90 do proponowanego koszyka', { family_id: 'paring-90' }],
    [2 * DAY + 42 * MIN, 'added_to_cart', 'Added Care oil 50 ml to a proposed cart', 'Dodał Olej do pielęgnacji 50 ml do proponowanego koszyka', { family_id: 'care-oil' }],
    [3 * DAY, 'rejected', 'You rejected a candle holder set: "not now"', 'Odrzucono zestaw świeczników: „nie teraz”', { family_id: 'candle-holder' }],
    [3 * DAY + 2 * HOUR, 'searched', 'Searched for "gift under 150 zł for a host"', 'Wyszukał „prezent do 150 zł dla gospodarza”'],
    [6 * DAY, 'limits_changed', 'You set the approval threshold to 300 zł', 'Próg zgody ustawiono na 300 zł'],
    [8 * DAY, 'paused', 'You paused the agent for the weekend', 'Agent wstrzymany na weekend'],
    [10 * DAY, 'resumed', 'You resumed the agent', 'Agent wznowiony'],
    [19 * DAY, 'connected', 'Connected with a new API key', 'Połączony nowym kluczem API'],
  ];
  return rows.map(([ago, kind, en, pl, extra], index) => ({ id: `act-${index + 1}`, at: now - ago, kind, summary: t(en, pl), ...extra }));
}

export function seedView(now: number): MyAgentView {
  return { account: seedAccount(now), approvals: seedApprovals(now), activity: seedActivity(now) };
}
