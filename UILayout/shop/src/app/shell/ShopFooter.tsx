import { Link, useLocation } from 'react-router';
import { Logo } from '@kovan/ds/components/Brand';
import { Footer } from '@kovan/ds/components/Navigation';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../i18n';
import { navText } from '../../i18n/nav';
import { routerLink } from './ShopHeader';

export function ShopFooter() {
  const { t } = useT();
  const x = useText(navText);
  const { pathname } = useLocation();
  const f = x.footer;
  const col = (title: string, links: [string, string][]) => ({
    title,
    links: links.map(([to, label]) => ({ to, label, current: pathname === to })),
  });
  return (
    <Footer
      brand={
        <Link to="/" aria-label={x.home} className="focus-ring inline-flex min-h-11 w-fit items-center rounded-sm text-text">
          <Logo label="KOVAN" className="text-text" />
        </Link>
      }
      note={t.footer.line}
      link={routerLink}
      columns={[
        col(x.groups.shop, [
          ['/products', f.all],
          ['/compare', f.compare],
          ['/wishlist', f.wishlist],
        ]),
        col(x.groups.help, [
          ['/faq', f.faq],
          ['/care', f.care],
          ['/contact', f.contact],
          ['/account/orders', f.orders],
        ]),
        col(x.groups.company, [
          ['/about', f.about],
          ['/b2b', f.b2b],
          ['/library', f.library],
        ]),
      ]}
      bottom={
        <>
          <span className="flex items-center gap-2">
            <Icon name="flame" size="sm" className="text-accent" />
            {f.built}
          </span>
          <span>{f.demo}</span>
        </>
      }
    />
  );
}
