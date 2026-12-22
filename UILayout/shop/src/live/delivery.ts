/** The delivery methods `store` offers (`api/store`: `DeliveryMethod`). */
import { ApiError } from '../api/error';
import type { LocalText } from './catalog';
import { connect } from './client';

export interface DeliveryMethod {
  key: string;
  names: LocalText;
  /** Minor units of `currency`, as is `freeFrom`. */
  price: number;
  currency: string;
  /** Without it the method is never free. */
  freeFrom?: number;
  /** Counted from the payment; 0 is the same day. */
  estimatedDays: number;
}

/** What delivery costs for lines summing to `linesTotal`: `DeliveryMethod::price_for` of `api/store`. */
export const priceFor = (method: DeliveryMethod, linesTotal: number) => (method.freeFrom !== undefined && linesTotal >= method.freeFrom ? 0 : method.price);

const malformed = () => new ApiError('Unavailable', 'The shop answered with something that is not a list of delivery methods.');
const whole = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0;

function read(value: unknown): DeliveryMethod {
  const v = (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;
  const names = (v.names ?? {}) as Record<string, unknown>;
  const { key, price, currency, free_from: freeFrom, estimated_days: estimatedDays } = v;
  if (typeof key !== 'string' || key === '' || !whole(price) || typeof currency !== 'string' || !whole(estimatedDays)) throw malformed();
  if (freeFrom !== undefined && freeFrom !== null && !whole(freeFrom)) throw malformed();
  return {
    key,
    names: { ...(typeof names.pl === 'string' && { pl: names.pl }), ...(typeof names.en === 'string' && { en: names.en }) },
    price,
    currency,
    ...(whole(freeFrom) && { freeFrom }),
    estimatedDays,
  };
}

export async function listDeliveryMethods(): Promise<DeliveryMethod[]> {
  const { get } = await connect();
  const body = await get('/store/delivery-methods');
  if (!Array.isArray(body)) throw malformed();
  return body.map(read);
}
