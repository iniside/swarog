/** The checkout and the page of the products, for what a request for approval names. */
import { useCallback, useEffect, useState } from 'react';
import { Navigate, Outlet, useLocation, useNavigate, useParams } from 'react-router';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { PageBoundary } from '../../app/PageBoundary';
import { NotFound } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { Failed, None } from '../account/RequestPage';
import { useAccount } from '../account/session';
import { getApproval } from '../approvals';
import type { Approval } from '../approvals';
import type { CartLine } from '../cart';
import { requestCheckout, RequestOrderContext } from '../requestOrder';
import { useMemberRead } from '../useMemberRead';
import { mayHold, readAttempt } from './attempt';
import { pickMethod, useDraft } from './draft';
import { Known } from './Frame';
import { checkoutText } from './text';

export function RequestCheckout() {
  const { companyId = '', id = '' } = useParams();
  const { status, userId } = useAccount();
  const { pathname } = useLocation();
  if (status === 'off') return <NotFound />;
  if (status === 'signedOut') return <Navigate to="/signin" replace state={{ from: pathname }} />;
  return (
    <Known>
      <Loaded key={`${userId} ${companyId} ${id}`} companyId={companyId} id={id} userId={userId} />
    </Known>
  );
}

interface Which {
  companyId: string;
  id: string;
  userId: string;
}

function Loaded({ companyId, id, userId }: Which) {
  const x = useText(checkoutText);
  const load = useCallback(() => getApproval(companyId, id, userId), [companyId, id, userId]);
  const { read, data, reload } = useMemberRead(load);
  if (data) return <Ordering companyId={companyId} request={data} userId={userId} />;
  if (read === 'loading') return <Skeleton className="h-64 w-full" label={x.loading} />;
  return read === 'failed' ? <Failed retry={() => void reload()} /> : <None />;
}

const linesOfRequest = ({ lines, currency }: Approval): CartLine[] =>
  lines.map(({ productId, title, quantity, unitPrice }) => ({ productId, familyId: '', name: title, names: {}, axes: [], price: unitPrice, currency, source: '', quantity }));

function Ordering({ companyId, request, userId }: { companyId: string; request: Approval; userId: string }) {
  const x = useText(checkoutText);
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const asked = { lines: linesOfRequest(request), method: request.delivery?.key ?? null };
  /** What is ordered at first: as it was sent from here, where that order may still wait, else as it was asked for. */
  const [first] = useState(() => {
    const sent = readAttempt();
    if (!sent || sent.requestId !== request.id || sent.userId !== userId || !mayHold(sent)) return asked;
    const lines = asked.lines.flatMap((line) => {
      const quantity = sent.lines.find((one) => one.product_id === line.productId)?.quantity;
      return quantity === undefined ? [] : [{ ...line, quantity }];
    });
    return { lines, method: sent.method };
  });
  const [lines, setLines] = useState(first.lines);
  const [ready, setReady] = useState(false);
  const base = requestCheckout(companyId, request.id);
  /** The delivery step tells whether the method goes to a locker, so another one starts there. */
  const deliverBy = (method: string | null) => {
    if (useDraft.getState().method === method) return;
    pickMethod(method, false);
    void navigate(`${base}/delivery`, { replace: true });
  };
  useEffect(() => {
    deliverBy(first.method);
    setReady(true);
    // Once, as the checkout is opened.
  }, []);
  if (!ready) return <Skeleton className="h-64 w-full" label={x.loading} />;
  const order = {
    id: request.id,
    companyId,
    lines,
    asked: { lines: asked.lines.map(({ productId, quantity }) => ({ product_id: productId, quantity })), method: asked.method },
    setQuantity: (productId: string, quantity: number) => setLines((now) => now.map((line) => (line.productId === productId ? { ...line, quantity } : line))),
    removeLine: (productId: string) => setLines((now) => now.filter((line) => line.productId !== productId)),
    restore: () => {
      setLines(asked.lines);
      deliverBy(asked.method);
    },
  };
  return (
    <RequestOrderContext value={order}>
      <PageBoundary key={pathname}>
        <Outlet />
      </PageBoundary>
    </RequestOrderContext>
  );
}
