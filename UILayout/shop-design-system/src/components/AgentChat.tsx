import { useId } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { cx } from '../lib/cx';
import { Icon } from '../icons';
import type { IconName } from '../icons';
import { Button } from './Button';

export function ChatConversation({ label, children, className }: { label: string; children: ReactNode; className?: string }) {
  return (
    <div role="log" aria-label={label} aria-live="polite" aria-relevant="additions" className={cx('flex flex-col gap-5', className)}>
      {children}
    </div>
  );
}

export function ChatNote({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <p className={cx('flex items-start gap-2 rounded-skin border-hairline border-dashed border-line px-3 py-2 type-caption text-muted', className)}>
      <Icon name="info" size="sm" aria-hidden="true" className="mt-0.5" />
      <span>{children}</span>
    </p>
  );
}

export function StreamedText({ shown, full, done }: { shown: string; full: string; done: boolean }) {
  return (
    <p className="type-body whitespace-pre-line">
      <span aria-hidden="true">
        {shown}
        {done ? null : <span className="ml-0.5 inline-block h-4 w-1 animate-pulse bg-accent align-middle motion-reduce:animate-none" />}
      </span>
      <span className="sr-only">{full}</span>
    </p>
  );
}

export function PromptChips({ label, prompts, onPick, disabled = false, className }: { label: string; prompts: string[]; onPick: (prompt: string) => void; disabled?: boolean; className?: string }) {
  const id = useId();
  return (
    <div className={cx('flex flex-col gap-2', className)}>
      <span id={id} className="type-caption text-muted">
        {label}
      </span>
      <ul aria-labelledby={id} className="flex flex-wrap gap-2">
        {prompts.map((prompt) => (
          <li key={prompt}>
            <button
              type="button"
              disabled={disabled}
              onClick={() => onPick(prompt)}
              className="focus-ring min-h-11 rounded-pill border-skin border-line bg-ground px-4 type-small text-text transition motion-strike duration-quick hover:border-accent hover:text-accent disabled:cursor-not-allowed disabled:opacity-60"
            >
              {prompt}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

export interface ChatComposerProps {
  value: string;
  onChange: (value: string) => void;
  onSubmit: (value: string) => void;
  label: string;
  placeholder: string;
  sendLabel: string;
  disabled?: boolean;
}

export function ChatComposer({ value, onChange, onSubmit, label, placeholder, sendLabel, disabled = false }: ChatComposerProps) {
  const id = useId();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (value.trim() && !disabled) onSubmit(value);
  };
  return (
    <form onSubmit={submit} className="flex items-end gap-2">
      <label htmlFor={id} className="sr-only">
        {label}
      </label>
      <input
        id={id}
        type="text"
        autoComplete="off"
        value={value}
        placeholder={placeholder}
        onChange={(event) => onChange(event.target.value)}
        className="focus-ring min-h-11 flex-1 rounded-skin border-skin border-line bg-ground px-3 type-body text-text placeholder:text-muted"
      />
      <Button type="submit" size="md" disabled={disabled || !value.trim()} aria-label={sendLabel} className="min-h-11" iconStart={<Icon name="arrowUp" size="md" aria-hidden="true" />}>
        <span className="sr-only md:not-sr-only">{sendLabel}</span>
      </Button>
    </form>
  );
}

export function ChatCard({ title, icon = 'sparkles', badge, children, actions, className }: { title: string; icon?: IconName; badge?: ReactNode; children?: ReactNode; actions?: ReactNode; className?: string }) {
  return (
    <section aria-label={title} className={cx('flex w-full flex-col gap-3 rounded-skin border-skin border-line bg-raised p-3', className)}>
      <div className="flex items-center justify-between gap-2">
        <span className="flex items-center gap-2 font-semibold">
          <Icon name={icon} size="sm" aria-hidden="true" className="text-accent" />
          {title}
        </span>
        {badge}
      </div>
      {children}
      {actions ? <div className="flex flex-wrap gap-2">{actions}</div> : null}
    </section>
  );
}

export interface ActionLogProps {
  title: string;
  emptyText: string;
  count: number;
  expanded: boolean;
  onToggle: () => void;
  toggleLabel: string;
  children: ReactNode;
}

export function ActionLog({ title, emptyText, count, expanded, onToggle, toggleLabel, children }: ActionLogProps) {
  const id = useId();
  return (
    <section aria-labelledby={id} className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <h3 id={id} className="flex items-center gap-2 type-caption font-semibold uppercase tracking-wide text-muted">
          <Icon name="list" size="sm" aria-hidden="true" />
          {title}
          {count > 0 ? <span className="rounded-pill bg-accent px-2 type-caption text-on-accent tabular-nums">{count}</span> : null}
        </h3>
        {count > 1 ? (
          <button type="button" onClick={onToggle} aria-expanded={expanded} className="focus-ring min-h-11 rounded-skin px-2 type-caption text-muted underline-offset-4 hover:text-text hover:underline">
            {toggleLabel}
          </button>
        ) : null}
      </div>
      {count === 0 ? <p className="type-caption text-muted">{emptyText}</p> : <ul className={cx('flex flex-col', expanded && 'max-h-48 overflow-auto overscroll-contain')}>{children}</ul>}
    </section>
  );
}

export interface ActionLogItemProps {
  label: string;
  time: string;
  undone: boolean;
  undoLabel: string;
  undoneLabel: string;
  onUndo?: () => void;
}

export function ActionLogItem({ label, time, undone, undoLabel, undoneLabel, onUndo }: ActionLogItemProps) {
  return (
    <li className="flex items-center gap-3 border-b border-line py-1 last:border-b-0">
      <Icon name={undone ? 'undo' : 'check'} size="sm" aria-hidden="true" className={undone ? 'text-muted' : 'text-success'} />
      <span className={cx('flex-1 type-small', undone ? 'text-muted line-through' : 'text-text')}>{label}</span>
      <span className="type-caption tabular-nums text-muted">{time}</span>
      {undone ? (
        <span className="type-caption text-muted">{undoneLabel}</span>
      ) : onUndo ? (
        <button type="button" onClick={onUndo} className="focus-ring inline-flex min-h-11 items-center gap-1 rounded-skin px-2 type-small text-accent hover:underline">
          <Icon name="undo" size="sm" aria-hidden="true" />
          {undoLabel}
        </button>
      ) : null}
    </li>
  );
}
