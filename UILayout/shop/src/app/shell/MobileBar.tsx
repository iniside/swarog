import { useLocation } from 'react-router';
import { MobileNav } from '@kovan/ds/components/Navigation';
import { Icon } from '@kovan/ds/icons';
import { useText } from '../../i18n';
import { navText } from '../../i18n/nav';
import { useLists } from '../../state/lists';
import { useSession } from '../../state/session';
import { routerLink } from './ShopHeader';

export function MobileBar() {
  const x = useText(navText);
  const { pathname } = useLocation();
  const wish = useLists((s) => s.wishlist.length);
  const signedIn = useSession((s) => Boolean(s.customer));
  const under = (...roots: string[]) => roots.some((r) => pathname === r || pathname.startsWith(`${r}/`));
  return (
    <MobileNav
      label={x.mobileLabel}
      link={routerLink}
      items={[
        { to: '/', label: x.mobile.home, icon: <Icon name="home" />, current: pathname === '/' },
        { to: '/products', label: x.mobile.shop, icon: <Icon name="grid" />, current: under('/products', '/product', '/compare') },
        { to: '/search', label: x.mobile.search, icon: <Icon name="search" />, current: under('/search') },
        { to: '/wishlist', label: x.mobile.wishlist, icon: <Icon name="heart" />, current: under('/wishlist'), count: wish, countLabel: x.wishCount(wish) },
        {
          to: signedIn ? '/account' : '/signin',
          label: x.mobile.account,
          icon: <Icon name="user" />,
          current: under('/account', '/signin', '/register', '/reset'),
        },
      ]}
    />
  );
}
