export function Stub({ name }: { name: string }) {
  return (
    <div className="rounded-skin border-skin border-dashed border-line p-12 text-center text-muted">
      <p className="type-mono">{name}</p>
    </div>
  );
}
