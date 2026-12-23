/** A delivered order's way to the customer's reviews of what it brought. */
import { useAsync } from '../lib/useAsync';
import { checkProducts } from './catalog';
import { OwnReview } from './OwnReview';
import type { LiveOrder } from './orders';

export function OrderReviews({ order, userId }: { order: LiveOrder; userId: string }) {
  // One product once, however many lines hold it.
  const bought = [...new Map(order.lines.flatMap((line) => (line.productId ? [[line.productId, line.title] as const] : [])))];
  const ids = bought.map(([id]) => id);
  const sold = useAsync(async () => (ids.length ? checkProducts(ids) : []), [ids.join('\n')]);
  return (
    <>
      {bought.map(([id, title]) => (
        <OwnReview
          key={id}
          productId={id}
          userId={userId}
          name={title}
          canWrite={sold.status === 'ready' ? sold.data.some((one) => one.productId === id && one.onSale) : undefined}
          unchecked={sold.status === 'error' ? sold.reload : undefined}
        />
      ))}
    </>
  );
}
