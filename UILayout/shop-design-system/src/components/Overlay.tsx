import { createContext, useCallback, useContext, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { ReactNode, RefObject } from 'react';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { Icon } from '../icons';
import { cx } from '../lib/cx';
import { toneBorder, toneText } from './Feedback';
import type { Tone } from './Feedback';

const focusable = 'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

let locks = 0;

export function useScrollLock(active: boolean) {
  useEffect(() => {
    if (!active) return;
    locks += 1;
    document.documentElement.dataset.scrollLock = '';
    return () => {
      locks -= 1;
      if (locks === 0) delete document.documentElement.dataset.scrollLock;
    };
  }, [active]);
}

function useLatest<T>(value: T) {
  const ref = useRef(value);
  useEffect(() => {
    ref.current = value;
  });
  return ref;
}

function useDialog(open: boolean, onClose: () => void) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useLatest(onClose);
  useScrollLock(open);
  useEffect(() => {
    if (!open) return;
    const previous = document.activeElement as HTMLElement | null;
    const node = ref.current;
    const first = node?.querySelector<HTMLElement>('[data-autofocus]') ?? node?.querySelector<HTMLElement>(focusable);
    (first ?? node)?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation();
        close.current();
        return;
      }
      if (event.key !== 'Tab' || !node) return;
      const items = Array.from(node.querySelectorAll<HTMLElement>(focusable));
      if (items.length === 0) return;
      const head = items[0];
      const tail = items[items.length - 1];
      if (event.shiftKey && document.activeElement === head) {
        event.preventDefault();
        tail?.focus();
      } else if (!event.shiftKey && document.activeElement === tail) {
        event.preventDefault();
        head?.focus();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
      previous?.focus();
    };
  }, [open, close]);
  return ref;
}

export interface DialogProps {
  open: boolean;
  onClose: () => void;
  title: string;
  closeLabel: string;
  children: ReactNode;
  footer?: ReactNode;
}

const strike = [0.2, 0, 0, 1] as const;
const drop = [0.3, 1.3, 0.5, 1] as const;

function CloseButton({ label, onClose }: { label: string; onClose: () => void }) {
  return (
    <button
      type="button"
      aria-label={label}
      onClick={onClose}
      className="focus-ring flex size-11 shrink-0 items-center justify-center rounded-skin text-muted transition motion-strike hover:bg-raised hover:text-text"
    >
      <Icon name="close" />
    </button>
  );
}

function Scrim({ onClose, strong }: { onClose: () => void; strong?: boolean }) {
  return (
    <motion.div
      aria-hidden="true"
      className={cx('absolute inset-0 bg-ground', strong ? 'opacity-80' : 'opacity-70')}
      initial={{ opacity: 0 }}
      animate={{ opacity: strong ? 0.8 : 0.7 }}
      exit={{ opacity: 0 }}
      transition={{ duration: 0.28, ease: strike }}
      onClick={onClose}
    />
  );
}

function ModalBody({ onClose, title, closeLabel, children, footer }: Omit<DialogProps, 'open'>) {
  const ref = useDialog(true, onClose);
  const reduce = useReducedMotion();
  const titleId = useId();
  return (
    <div className="fixed inset-0 z-modal flex items-end justify-center p-0 sm:items-center sm:p-4">
      <Scrim onClose={onClose} strong />
      <motion.div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        initial={reduce ? { opacity: 0 } : { opacity: 0, y: 24, scale: 0.98 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={reduce ? { opacity: 0 } : { opacity: 0, y: 16, scale: 0.98 }}
        transition={{ duration: reduce ? 0.01 : 0.32, ease: strike }}
        className="relative flex max-h-full w-full max-w-xl flex-col gap-4 overflow-auto rounded-skin border-skin border-line bg-surface p-6 shadow-3 outline-none"
      >
        <div className="flex items-start justify-between gap-4">
          <h2 id={titleId} className="type-heading">
            {title}
          </h2>
          <CloseButton label={closeLabel} onClose={onClose} />
        </div>
        <div>{children}</div>
        {footer ? <div className="flex flex-wrap justify-end gap-3">{footer}</div> : null}
      </motion.div>
    </div>
  );
}

export function Modal({ open, ...rest }: DialogProps) {
  return <AnimatePresence>{open ? <ModalBody key="modal" {...rest} /> : null}</AnimatePresence>;
}

type Side = 'left' | 'right' | 'bottom';

const offscreen: Record<Side, { x?: string; y?: string }> = {
  right: { x: '100%' },
  left: { x: '-100%' },
  bottom: { y: '100%' },
};

function DrawerBody({ onClose, title, closeLabel, children, footer, side }: Omit<DialogProps, 'open'> & { side: Side }) {
  const ref = useDialog(true, onClose);
  const reduce = useReducedMotion();
  const titleId = useId();
  const place =
    side === 'bottom'
      ? 'inset-x-0 bottom-0 max-h-5/6 rounded-t-skin border-t-skin'
      : cx('inset-y-0 w-full max-w-md', side === 'right' ? 'right-0 border-l-skin' : 'left-0 border-r-skin');
  const from = reduce ? { opacity: 0 } : { opacity: 1, ...offscreen[side] };
  return (
    <div className="fixed inset-0 z-drawer">
      <Scrim onClose={onClose} />
      <motion.div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        initial={from}
        animate={{ opacity: 1, x: 0, y: 0 }}
        exit={from}
        transition={reduce ? { duration: 0.01 } : { duration: 0.42, ease: strike }}
        className={cx('absolute flex flex-col border-line bg-surface shadow-3 outline-none', place)}
      >
        {side === 'bottom' ? <span aria-hidden="true" className="mx-auto mt-2 h-1 w-10 rounded-pill bg-line" /> : null}
        <div className="flex items-center justify-between gap-4 border-b border-line px-4 py-2">
          <h2 id={titleId} className="type-title">
            {title}
          </h2>
          <CloseButton label={closeLabel} onClose={onClose} />
        </div>
        <div className="flex-1 overflow-auto overscroll-contain p-4">{children}</div>
        {footer ? <div className="border-t border-line p-4">{footer}</div> : null}
      </motion.div>
    </div>
  );
}

export function Drawer({ open, side = 'right', ...rest }: DialogProps & { side?: Side }) {
  return <AnimatePresence>{open ? <DrawerBody key="drawer" side={side} {...rest} /> : null}</AnimatePresence>;
}

export type TooltipPlacement = 'top' | 'bottom';

export function Tooltip({ text, children, placement = 'top' }: { text: string; children: ReactNode; placement?: TooltipPlacement }) {
  const [hidden, setHidden] = useState(false);
  const id = useId();
  return (
    <span
      className="group relative inline-flex"
      onKeyDown={(event) => event.key === 'Escape' && setHidden(true)}
      onPointerLeave={() => setHidden(false)}
      onBlur={() => setHidden(false)}
    >
      {children}
      <span
        id={id}
        role="tooltip"
        className={cx(
          'pointer-events-none absolute left-1/2 z-tooltip w-max max-w-xs -translate-x-1/2 rounded-sm border-hairline border-line bg-raised px-2 py-1 type-caption text-text opacity-0 shadow-2 transition motion-strike',
          placement === 'top' ? 'bottom-full mb-2 translate-y-1' : 'top-full mt-2 -translate-y-1',
          !hidden && 'group-focus-within:translate-y-0 group-focus-within:opacity-100 group-hover:translate-y-0 group-hover:opacity-100 group-hover:delay-150',
        )}
      >
        {text}
      </span>
    </span>
  );
}

export interface PopoverProps {
  open: boolean;
  onClose: () => void;
  children: ReactNode;
  className?: string;
  align?: 'start' | 'end';
  label?: string;
  ignore?: RefObject<HTMLElement | null>;
}

export function Popover({ open, onClose, children, className, align = 'start', label, ignore }: PopoverProps) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useLatest(onClose);
  const reduce = useReducedMotion();
  useEffect(() => {
    if (!open) return;
    const onDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (ignore?.current?.contains(target)) return;
      if (ref.current && !ref.current.contains(target)) close.current();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        close.current();
        ignore?.current?.focus();
      }
    };
    document.addEventListener('pointerdown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open, close, ignore]);
  return (
    <AnimatePresence>
      {open ? (
        <motion.div
          ref={ref}
          role={label ? 'dialog' : undefined}
          aria-label={label}
          initial={reduce ? { opacity: 0 } : { opacity: 0, y: -6 }}
          animate={{ opacity: 1, y: 0 }}
          exit={reduce ? { opacity: 0 } : { opacity: 0, y: -4 }}
          transition={{ duration: reduce ? 0.01 : 0.18, ease: strike }}
          className={cx(
            'absolute top-full z-tooltip mt-2 rounded-skin border-skin border-line bg-surface p-4 shadow-3',
            align === 'end' ? 'right-0' : 'left-0',
            className,
          )}
        >
          {children}
        </motion.div>
      ) : null}
    </AnimatePresence>
  );
}

export interface ToastInput {
  title: string;
  body?: string;
  tone?: Tone;
  actionLabel?: string;
  onAction?: () => void;
  ttlMs?: number;
}

interface ToastItem extends ToastInput {
  id: number;
}

const ToastContext = createContext<(toast: ToastInput) => void>(() => undefined);

export function useToast() {
  return useContext(ToastContext);
}

export function ToastProvider({ children, dismissLabel }: { children: ReactNode; dismissLabel: string }) {
  const [items, setItems] = useState<ToastItem[]>([]);
  const next = useRef(1);
  const reduce = useReducedMotion();
  const dismiss = useCallback((id: number) => setItems((list) => list.filter((item) => item.id !== id)), []);
  const push = useCallback(
    (toast: ToastInput) => {
      const id = next.current++;
      setItems((list) => [...list.slice(-3), { ...toast, id }]);
      window.setTimeout(() => dismiss(id), toast.ttlMs ?? 6000);
    },
    [dismiss],
  );
  const value = useMemo(() => push, [push]);
  return (
    <ToastContext.Provider value={value}>
      {children}
      <div aria-live="polite" className="pointer-events-none fixed inset-x-0 bottom-20 z-toast flex flex-col items-center gap-2 p-4 md:bottom-0 md:items-end">
        <AnimatePresence initial={false}>
          {items.map((item) => (
            <motion.div
              key={item.id}
              layout={!reduce}
              role="status"
              initial={reduce ? { opacity: 0 } : { opacity: 0, y: 24, scale: 0.96 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={reduce ? { opacity: 0 } : { opacity: 0, x: 40 }}
              transition={reduce ? { duration: 0.01 } : { duration: 0.5, ease: drop }}
              className={cx('pointer-events-auto flex w-full max-w-sm items-start gap-3 rounded-skin border-skin bg-raised p-4 shadow-3', toneBorder[item.tone ?? 'neutral'])}
            >
              {item.tone && item.tone !== 'neutral' ? (
                <Icon name={item.tone === 'danger' ? 'error' : item.tone === 'warning' ? 'alert' : item.tone === 'success' ? 'checkCircle' : 'info'} className={cx('mt-0.5', toneText[item.tone])} />
              ) : null}
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <p className="font-semibold">{item.title}</p>
                {item.body ? <p className="type-small text-muted">{item.body}</p> : null}
              </div>
              {item.actionLabel ? (
                <button
                  type="button"
                  className="focus-ring min-h-11 rounded-skin px-2 type-small font-semibold text-accent hover:underline"
                  onClick={() => {
                    item.onAction?.();
                    dismiss(item.id);
                  }}
                >
                  {item.actionLabel}
                </button>
              ) : null}
              <button
                type="button"
                aria-label={dismissLabel}
                className="focus-ring flex size-11 shrink-0 items-center justify-center rounded-skin text-muted hover:text-text"
                onClick={() => dismiss(item.id)}
              >
                <Icon name="close" size="sm" />
              </button>
            </motion.div>
          ))}
        </AnimatePresence>
      </div>
    </ToastContext.Provider>
  );
}
