import { ProductLib } from './commerce/ProductLib';
import { DetailLib } from './commerce/DetailLib';
import { BrowseLib, ViewerLib } from './commerce/BrowseLib';
import { CartLib } from './commerce/CartLib';
import { commerceText } from './text/commerce';

export function CommerceSection() {
  return (
    <>
      <ProductLib />
      <DetailLib />
      <ViewerLib />
      <BrowseLib />
      <CartLib />
    </>
  );
}

const nav = (key: keyof typeof commerceText.en.nav) => ({ en: commerceText.en.nav[key], pl: commerceText.pl.nav[key] });

export const commerceNav: { id: string; en: string; pl: string }[] = [
  { id: 'product', ...nav('product') },
  { id: 'product-detail', ...nav('detail') },
  { id: 'viewer', ...nav('viewer') },
  { id: 'browse', ...nav('browse') },
  { id: 'cart-checkout', ...nav('cart') },
];
