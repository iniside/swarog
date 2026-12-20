import { useEffect, useId, useRef } from 'react';
import type { FocusEvent as ReactFocusEvent, KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent, ReactNode } from 'react';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { Icon } from '../icons';
import { cx } from '../lib/cx';

export interface LinkOptions {
  current?: boolean;
  label?: string;
  onClick?: () => void;
}

export type LinkRender = (to: string, children: ReactNode, className: string, options?: LinkOptions) => ReactNode;

const strike = [0.2, 0, 0, 1] as const;

export const navLinkClass = (current = false) =>
  cx(
    'focus-ring relative flex min-h-11 items-center gap-2 rounded-skin px-3 type-small font-semibold transition motion-strike duration-quick',
    current ? 'text-accent' : 'text-muted hover:text-text',
  );

export const navIconClass = (current = false) =>
  cx(
    'focus-ring relative flex min-h-11 min-w-11 items-center justify-center gap-2 rounded-skin px-2 type-small font-semibold transition motion-strike duration-quick hover:bg-raised',
    current ? 'text-accent' : 'text-text',
  );

export function CountDot({ count, label }: { count: number; label: string }) {
  if (count <= 0) return null;
  return (
    <span className="absolute -right-0.5 -top-0.5 flex min-w-5 items-center justify-center rounded-pill bg-accent px-1 type-caption font-semibold text-on-accent">
      <span aria-hidden="true">{count > 99 ? '99+' : String(count)}</span>
      <span className="sr-only">{label}</span>
    </span>
  );
}

export interface HeaderProps {
  label: string;
  children: ReactNode;
  secondary?: ReactNode;
  below?: ReactNode;
}

export function Header({ label, children, secondary, below }: HeaderProps) {
  return (
    <header aria-label={label} className="sticky top-0 z-header border-b border-line bg-ground">
      <div className="mx-auto flex min-h-16 max-w-screen-2xl items-center gap-2 px-4 lg:gap-6">{children}</div>
      {below}
      {secondary ? (
        <div className="hidden border-t border-line bg-surface lg:block">
          <div className="mx-auto flex max-w-screen-2xl items-center gap-1 overflow-x-auto px-4">{secondary}</div>
        </div>
      ) : null}
    </header>
  );
}

export interface MegaCategory {
  to: string;
  name: string;
  blurb: string;
  media: ReactNode;
}

export interface MegaFeature {
  to: string;
  eyebrow: string;
  name: string;
  tagline: string;
  price: string;
  media: ReactNode;
}

export interface MegaLink {
  to: string;
  label: string;
  hint: string;
}

export interface MegaMenuProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  trigger: ReactNode;
  label: string;
  categories: MegaCategory[];
  featured: MegaFeature;
  linksTitle: string;
  links: MegaLink[];
  allLink: { to: string; label: string };
  link: LinkRender;
}

const focusables = (root: HTMLElement | null) => Array.from(root?.querySelectorAll<HTMLElement>('a[href], button:not([disabled])') ?? []);

export function MegaMenu({ open, onOpenChange, trigger, label, categories, featured, linksTitle, links, allLink, link }: MegaMenuProps) {
  const reduce = useReducedMotion();
  const panelId = useId();
  const wrap = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const timer = useRef<number | undefined>(undefined);
  const byHover = useRef(false);
  const change = useRef(onOpenChange);
  change.current = onOpenChange;

  const clear = () => window.clearTimeout(timer.current);
  const later = (next: boolean, ms: number) => {
    clear();
    timer.current = window.setTimeout(() => {
      byHover.current = next;
      change.current(next);
    }, ms);
  };

  useEffect(() => clear, []);

  useEffect(() => {
    if (!open) return;
    const onDown = (event: PointerEvent) => {
      if (wrap.current && !wrap.current.contains(event.target as Node)) change.current(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      change.current(false);
      button.current?.focus();
    };
    document.addEventListener('pointerdown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);

  const enter = (event: ReactPointerEvent) => {
    if (event.pointerType !== 'mouse') return;
    if (open) clear();
    else later(true, 160);
  };
  const leave = (event: ReactPointerEvent) => {
    if (event.pointerType !== 'mouse') return;
    if (open && byHover.current) later(false, 320);
    else clear();
  };
  const click = () => {
    clear();
    if (open && byHover.current) {
      byHover.current = false;
      return;
    }
    byHover.current = false;
    onOpenChange(!open);
  };
  const triggerKey = (event: ReactKeyboardEvent) => {
    if (event.key !== 'ArrowDown') return;
    event.preventDefault();
    byHover.current = false;
    onOpenChange(true);
    window.requestAnimationFrame(() => focusables(panel.current)[0]?.focus());
  };
  const panelKey = (event: ReactKeyboardEvent) => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const items = focusables(panel.current);
    const index = items.indexOf(document.activeElement as HTMLElement);
    if (index < 0) return;
    event.preventDefault();
    const next = event.key === 'ArrowDown' ? (index + 1) % items.length : (index - 1 + items.length) % items.length;
    items[next]?.focus();
  };
  const blur = (event: ReactFocusEvent) => {
    const to = event.relatedTarget as Node | null;
    if (open && to && wrap.current && !wrap.current.contains(to)) onOpenChange(false);
  };
  const close = () => onOpenChange(false);

  return (
    <div ref={wrap} onPointerEnter={enter} onPointerLeave={leave} onBlur={blur}>
      <button
        ref={button}
        type="button"
        aria-expanded={open}
        aria-controls={panelId}
        onClick={click}
        onKeyDown={triggerKey}
        className={navLinkClass(open)}
      >
        {trigger}
        <Icon name="chevronDown" size="sm" className={cx('transition motion-strike duration-base', open && 'rotate-180')} />
      </button>
      <AnimatePresence>
        {open ? (
          <motion.div
            ref={panel}
            id={panelId}
            role="region"
            aria-label={label}
            onKeyDown={panelKey}
            initial={reduce ? { opacity: 0 } : { opacity: 0, y: -8 }}
            animate={{ opacity: 1, y: 0 }}
            exit={reduce ? { opacity: 0 } : { opacity: 0, y: -6 }}
            transition={{ duration: reduce ? 0.01 : 0.24, ease: strike }}
            className="absolute inset-x-0 top-full border-b border-line bg-surface shadow-3"
          >
            <div className="mx-auto grid max-w-screen-2xl gap-8 px-4 py-8 xl:grid-cols-12">
              <ul className="grid grid-cols-2 gap-4 xl:col-span-7 xl:grid-cols-4">
                {categories.map((c) => (
                  <li key={c.to}>
                    {link(
                      c.to,
                      <>
                        <span className="block transition motion-heat duration-slow group-hover:-translate-y-1 motion-reduce:transform-none">{c.media}</span>
                        <span className="mt-3 block type-title text-text group-hover:text-accent">{c.name}</span>
                        <span className="mt-1 block type-small text-muted">{c.blurb}</span>
                      </>,
                      'group focus-ring block rounded-skin p-2 transition motion-strike hover:bg-raised',
                      { onClick: close },
                    )}
                  </li>
                ))}
              </ul>
              <div className="grid gap-6 sm:grid-cols-2 xl:col-span-5">
                {link(
                  featured.to,
                  <>
                    <span className="block">{featured.media}</span>
                    <span className="mt-3 block type-caption font-semibold uppercase text-accent">{featured.eyebrow}</span>
                    <span className="mt-1 block type-title text-text">{featured.name}</span>
                    <span className="mt-1 block type-small text-muted">{featured.tagline}</span>
                    <span className="mt-2 block type-body font-semibold text-text">{featured.price}</span>
                  </>,
                  'group focus-ring block rounded-skin border-skin border-line bg-raised p-3 transition motion-strike hover:border-accent',
                  { onClick: close },
                )}
                <div className="flex flex-col gap-1">
                  <p className="px-3 type-caption font-semibold uppercase text-muted">{linksTitle}</p>
                  {links.map((l) => (
                    <span key={l.to} className="block">
                      {link(
                        l.to,
                        <>
                          <span className="block type-body font-semibold text-text group-hover:text-accent">{l.label}</span>
                          <span className="block type-small text-muted">{l.hint}</span>
                        </>,
                        'group focus-ring block min-h-11 rounded-skin px-3 py-2 transition motion-strike hover:bg-raised',
                        { onClick: close },
                      )}
                    </span>
                  ))}
                  <span className="mt-auto block pt-2">
                    {link(
                      allLink.to,
                      <>
                        {allLink.label}
                        <Icon name="arrowRight" size="sm" />
                      </>,
                      'focus-ring inline-flex min-h-11 items-center gap-2 rounded-skin px-3 type-small font-semibold text-accent hover:underline',
                      { onClick: close },
                    )}
                  </span>
                </div>
              </div>
            </div>
          </motion.div>
        ) : null}
      </AnimatePresence>
    </div>
  );
}

export interface NavGroup {
  title: string;
  links: { to: string; label: string; current?: boolean }[];
}

export function NavList({ group, link, onNavigate }: { group: NavGroup; link: LinkRender; onNavigate?: () => void }) {
  const id = useId();
  return (
    <nav aria-labelledby={id} className="flex flex-col gap-1">
      <p id={id} className="px-3 type-caption font-semibold uppercase text-muted">
        {group.title}
      </p>
      <ul className="flex flex-col">
        {group.links.map((l) => (
          <li key={l.to}>
            {link(
              l.to,
              l.label,
              cx(
                'focus-ring flex min-h-11 items-center rounded-skin px-3 type-body transition motion-strike hover:bg-raised',
                l.current ? 'font-semibold text-accent' : 'text-text',
              ),
              { current: l.current, onClick: onNavigate },
            )}
          </li>
        ))}
      </ul>
    </nav>
  );
}

export interface FooterProps {
  brand: ReactNode;
  note: string;
  columns: NavGroup[];
  link: LinkRender;
  bottom: ReactNode;
}

export function Footer({ brand, note, columns, link, bottom }: FooterProps) {
  return (
    <footer className="border-t border-line bg-surface">
      <div className="mx-auto grid max-w-screen-2xl gap-10 px-4 py-14 md:grid-cols-12">
        <div className="flex flex-col gap-4 md:col-span-4">
          {brand}
          <p className="max-w-sm type-small text-muted">{note}</p>
        </div>
        <div className="grid grid-cols-2 gap-8 sm:grid-cols-3 md:col-span-8">
          {columns.map((c) => (
            <NavList key={c.title} group={c} link={link} />
          ))}
        </div>
      </div>
      <div className="border-t border-line">
        <div className="mx-auto flex max-w-screen-2xl flex-wrap items-center justify-between gap-3 px-4 py-5 type-caption text-muted">{bottom}</div>
      </div>
    </footer>
  );
}

export interface MobileNavItem {
  to: string;
  label: string;
  icon: ReactNode;
  current: boolean;
  count?: number;
  countLabel?: string;
}

export function MobileNav({ label, items, link }: { label: string; items: MobileNavItem[]; link: LinkRender }) {
  const reduce = useReducedMotion();
  return (
    <>
      <div aria-hidden="true" className="h-20 lg:hidden" />
      <nav
        aria-label={label}
        className="fixed inset-x-0 bottom-0 z-sticky border-t border-line bg-surface shadow-3 lg:hidden"
        style={{ paddingBottom: 'env(safe-area-inset-bottom)' }}
      >
        <ul className="mx-auto grid max-w-lg grid-cols-5">
          {items.map((item) => (
            <li key={item.to}>
              {link(
                item.to,
                <>
                  <span className="relative">
                    {item.icon}
                    {item.count ? <CountDot count={item.count} label={item.countLabel ?? ''} /> : null}
                  </span>
                  <span className="type-caption">{item.label}</span>
                  {item.current ? (
                    <motion.span
                      layoutId={reduce ? undefined : 'kovan-mobile-nav'}
                      aria-hidden="true"
                      className="absolute inset-x-4 top-0 h-0.5 rounded-pill bg-accent"
                    />
                  ) : null}
                </>,
                cx(
                  'focus-ring relative flex min-h-14 flex-col items-center justify-center gap-1 transition motion-strike',
                  item.current ? 'text-accent' : 'text-muted hover:text-text',
                ),
                { current: item.current },
              )}
            </li>
          ))}
        </ul>
      </nav>
    </>
  );
}
