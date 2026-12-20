import { useState } from 'react';
import type { FormEvent } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { SearchField } from '@kovan/ds/components/Field';
import { ImageSlot } from '@kovan/ds/components/Product';
import { ArrowRight, Search } from 'lucide-react';
import { useText } from '../../i18n';
import { helpText } from '../../i18n/help';

const paths = [
  { key: 'home', to: '/' },
  { key: 'products', to: '/products' },
  { key: 'care', to: '/care' },
  { key: 'orders', to: '/account/orders' },
  { key: 'contact', to: '/contact' },
] as const;

export function NotFound() {
  const x = useText(helpText).notFound;
  const navigate = useNavigate();
  const [query, setQuery] = useState('');

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const q = query.trim();
    navigate(q ? `/search?q=${encodeURIComponent(q)}` : '/search');
  };

  return (
    <div className="grid items-center gap-12 py-6 lg:grid-cols-2 lg:py-12">
      <div className="flex flex-col gap-8">
        <header className="flex flex-col gap-4">
          <span className="type-mono text-accent">{x.eyebrow}</span>
          <h1 className="type-display-xl md:type-display-2xl">{x.title}</h1>
          <p className="max-w-prose type-body-lg text-muted">{x.lead}</p>
        </header>
        <form role="search" onSubmit={submit} className="flex max-w-xl flex-col gap-3 sm:flex-row sm:items-end">
          <SearchField
            label={x.search}
            placeholder={x.placeholder}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            icon={<Search aria-hidden="true" className="size-5" />}
            className="flex-1"
          />
          <Button type="submit">{x.go}</Button>
        </form>
        <nav aria-labelledby="not-found-links" className="flex flex-col gap-3">
          <h2 id="not-found-links" className="type-title">
            {x.linksTitle}
          </h2>
          <ul className="flex flex-col border-t border-line">
            {paths.map((p) => (
              <li key={p.key} className="border-b border-line">
                <Link to={p.to} className="focus-ring group flex min-h-11 items-center justify-between gap-4 rounded-sm py-3 transition motion-strike hover:text-accent">
                  {x.links[p.key]}
                  <ArrowRight aria-hidden="true" className="size-5 text-muted transition motion-strike group-hover:translate-x-1 group-hover:text-accent motion-reduce:transform-none" />
                </Link>
              </li>
            ))}
          </ul>
        </nav>
      </div>
      <ImageSlot shape="hook" ratio="portrait" alt={x.image} lit className="mx-auto max-w-md" />
    </div>
  );
}
