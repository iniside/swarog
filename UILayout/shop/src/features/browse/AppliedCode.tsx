import { Button } from '@kovan/ds/components/Button';

/** A code that counts in the cart, with the way to take it off. */
export function AppliedCode({ label, detail, remove, removeLabel, onRemove }: { label: string; detail?: string; remove: string; removeLabel: string; onRemove: () => void }) {
  return (
    <div className="flex items-start justify-between gap-3 rounded-skin border-skin border-success bg-raised p-3">
      <div className="flex flex-col gap-1">
        <p className="type-small font-semibold text-success">{label}</p>
        {detail ? <p className="type-caption text-muted">{detail}</p> : null}
      </div>
      <Button variant="ghost" size="sm" aria-label={removeLabel} onClick={onRemove}>
        {remove}
      </Button>
    </div>
  );
}
