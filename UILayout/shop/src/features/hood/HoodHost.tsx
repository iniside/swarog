import { useEffect, useState } from 'react';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { Drawer } from '@kovan/ds/components/Overlay';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../i18n';
import { hoodText } from '../../i18n/hood';
import { unseenCount, useHood } from '../../state/hood';
import { useSettings } from '../../state/settings';
import { HoodPanel } from './HoodPanel';
import { useAmbient, useMedia } from './useAmbient';

function HoodSurface() {
  const x = useText(hoodText);
  const [open, setOpen] = useState(false);
  const wide = useMedia('(min-width: 96rem)');
  const tablet = useMedia('(min-width: 48rem)');
  const paused = useHood((s) => s.paused);
  const total = useHood((s) => s.total);
  const unseen = useHood(unseenCount);
  const markSeen = useHood((s) => s.markSeen);
  useAmbient(!paused);

  const { lang } = useT();
  const calm = useReducedMotion();
  const latest = useHood((s) => s.events[0]);
  const [ticker, setTicker] = useState<string>();
  // Below the rail breakpoint the newest event of the visitor shows for a moment above the button,
  // so the platform is visible at work even with the panel closed.
  useEffect(() => {
    if (!latest || latest.ambient) return;
    setTicker(latest.id);
    const timer = window.setTimeout(() => setTicker(undefined), 4200);
    return () => window.clearTimeout(timer);
  }, [latest]);
  const showTicker = !wide && !open && latest !== undefined && ticker === latest.id;

  const visible = wide || open;
  useEffect(() => {
    if (visible) markSeen();
  }, [visible, total, markSeen]);
  useEffect(() => {
    if (wide) setOpen(false);
  }, [wide]);

  return (
    <>
      <aside
        aria-label={x.title}
        className="hidden 2xl:sticky 2xl:top-0 2xl:flex 2xl:h-screen 2xl:w-96 2xl:shrink-0 2xl:flex-col 2xl:self-start 2xl:overflow-y-auto 2xl:overscroll-contain 2xl:border-l-skin 2xl:border-line 2xl:bg-ground 2xl:p-5"
      >
        {wide ? <HoodPanel heading /> : null}
      </aside>

      <div aria-live="polite" className="pointer-events-none fixed bottom-36 right-4 z-sticky flex max-w-xs justify-end md:bottom-20 md:right-6 2xl:hidden">
        <AnimatePresence>
          {showTicker && latest ? (
            <motion.div
              key={latest.id}
              initial={calm ? false : { opacity: 0, y: 8 }}
              animate={{ opacity: 1, y: 0 }}
              exit={calm ? { opacity: 0 } : { opacity: 0, y: 8 }}
              className="rounded-skin border-skin border-accent bg-raised px-3 py-2 shadow-glow"
            >
              <p className="type-caption font-mono text-accent">{latest.path.map((id) => x.names[id]).join(' → ')}</p>
              <p className="type-small text-text">{latest.plain[lang]}</p>
            </motion.div>
          ) : null}
        </AnimatePresence>
      </div>

      <button
        type="button"
        onClick={() => setOpen(true)}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={unseen > 0 ? `${x.open}, ${x.unread(unseen)}` : x.open}
        className="focus-ring fixed bottom-20 right-4 z-sticky flex min-h-11 items-center gap-2 rounded-pill border-skin border-line bg-raised px-4 shadow-2 transition motion-strike hover:border-accent md:bottom-6 md:right-6 2xl:hidden"
      >
        <Icon name="eye" size="sm" />
        <span className="type-small font-semibold">{x.title}</span>
        {unseen > 0 ? (
          <span aria-hidden="true" className="flex min-w-6 items-center justify-center rounded-pill bg-accent px-1 type-caption font-semibold text-on-accent">
            {unseen > 99 ? '99+' : unseen}
          </span>
        ) : null}
      </button>

      <Drawer open={open && !wide} onClose={() => setOpen(false)} title={x.title} closeLabel={x.close} side={tablet ? 'right' : 'bottom'}>
        <HoodPanel heading={false} />
      </Drawer>
    </>
  );
}

export function HoodHost() {
  const on = useSettings((s) => s.hood);
  return on ? <HoodSurface /> : null;
}
