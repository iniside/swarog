import { useEffect, useState } from 'react';
import { Link, useLocation } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../i18n/core';
import { refreshWishes, useWishes, visible } from './wishes';
import { wishText } from './wishText';

/** Says, on whichever page, that some of the browser's list did not reach the account. */
export function WishNotice() {
  const { t } = useI18n();
  const x = useText(wishText);
  const left = useWishes((state) => state.left);
  const kept = useWishes((state) => (state.left ? new Set(visible(state.copy, state.user).map((id) => state.families[id] ?? id)).size : 0));
  const onList = useLocation().pathname === '/wishlist';
  const [closed, setClosed] = useState(false);
  useEffect(() => setClosed(false), [left]);
  // The live region is always there, so what appears in it is read out.
  return (
    <div aria-live="polite">
      {left && (onList || !closed) && (
        <Banner
          className="mb-6"
          tone="warning"
          title={left === 'noRoom' ? x.noRoomTitle : x.moveFailedTitle}
          action={
            <div className="flex flex-wrap gap-2">
              {left === 'failed' && (
                <Button variant="secondary" size="sm" onClick={() => void refreshWishes()}>
                  {t.state.retry}
                </Button>
              )}
              {!onList && (
                <>
                  <Link to="/wishlist" className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                    {x.showList}
                  </Link>
                  <Button variant="ghost" size="sm" onClick={() => setClosed(true)}>
                    {t.common.dismiss}
                  </Button>
                </>
              )}
            </div>
          }
        >
          {left === 'noRoom' ? x.noRoom(kept) : x.moveFailed}
        </Banner>
      )}
    </div>
  );
}
