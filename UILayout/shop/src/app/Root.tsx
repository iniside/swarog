import { createHashRouter, createMemoryRouter, RouterProvider } from 'react-router';
import type { RouteObject } from 'react-router';
import { AccountLayout } from '../pages/account/AccountLayout';
import { Addresses } from '../pages/account/Addresses';
import { Alerts } from '../pages/account/Alerts';
import { GiftCards } from '../pages/account/GiftCards';
import { Loyalty } from '../pages/account/Loyalty';
import { Notifications } from '../pages/account/Notifications';
import { Overview } from '../pages/account/Overview';
import { Profile } from '../pages/account/Profile';
import { Register } from '../pages/account/Register';
import { Reset } from '../pages/account/Reset';
import { SignIn } from '../pages/account/SignIn';
import { PaymentMethods } from '../pages/account/PaymentMethods';
import { Subscriptions } from '../pages/account/Subscriptions';
import { MyAgent } from '../pages/agent/MyAgent';
import { Approvals } from '../pages/b2b/Approvals';
import { B2bLayout } from '../pages/b2b/B2bLayout';
import { BulkOrder } from '../pages/b2b/BulkOrder';
import { Catalogue } from '../pages/b2b/Catalogue';
import { Company } from '../pages/b2b/Company';
import { Invoices } from '../pages/b2b/Invoices';
import { Users } from '../pages/b2b/Users';
import { Cart } from '../pages/Cart';
import { CheckoutAddress } from '../pages/checkout/CheckoutAddress';
import { CheckoutDelivery } from '../pages/checkout/CheckoutDelivery';
import { CheckoutPayment } from '../pages/checkout/CheckoutPayment';
import { CheckoutStart } from '../pages/checkout/CheckoutStart';
import { Confirmed } from '../pages/checkout/Confirmed';
import { Confirming } from '../pages/checkout/Confirming';
import { Expired } from '../pages/checkout/Expired';
import { ProviderPage } from '../pages/checkout/ProviderPage';
import { Compare } from '../pages/Compare';
import { Configurator } from '../pages/Configurator';
import { Home } from '../pages/Home';
import { About } from '../pages/info/About';
import { CareGuide } from '../pages/info/CareGuide';
import { CareGuides } from '../pages/info/CareGuides';
import { Contact } from '../pages/info/Contact';
import { Faq } from '../pages/info/Faq';
import { Maintenance } from '../pages/info/Maintenance';
import { NotFound } from '../pages/info/NotFound';
import { Library } from '../pages/Library';
import { Listing } from '../pages/Listing';
import { OrderDetail } from '../pages/orders/OrderDetail';
import { OrderHistory } from '../pages/orders/OrderHistory';
import { RefundStatus } from '../pages/orders/RefundStatus';
import { ReturnRequest } from '../pages/orders/ReturnRequest';
import { Product } from '../pages/Product';
import { Search } from '../pages/Search';
import { Subscribe } from '../pages/Subscribe';
import { Wishlist } from '../pages/Wishlist';
import { Shell } from './Shell';
import { PlayStrip } from './shell/PlayStrip';

export const routes: RouteObject[] = [
  {
    element: <Shell />,
    children: [
      { path: '/', element: <Home /> },
      { path: '/products', element: <Listing /> },
      { path: '/search', element: <Search /> },
      { path: '/product/:id', element: <Product /> },
      { path: '/product/:id/configure', element: <Configurator /> },
      { path: '/subscribe/:id', element: <Subscribe /> },
      { path: '/compare', element: <Compare /> },
      { path: '/wishlist', element: <Wishlist /> },
      { path: '/cart', element: <Cart /> },
      { path: '/checkout', element: <CheckoutStart /> },
      { path: '/checkout/address', element: <CheckoutAddress /> },
      { path: '/checkout/delivery', element: <CheckoutDelivery /> },
      { path: '/checkout/payment', element: <CheckoutPayment /> },
      { path: '/checkout/confirming/:orderId', element: <Confirming /> },
      { path: '/checkout/confirmed/:orderId', element: <Confirmed /> },
      { path: '/checkout/expired', element: <Expired /> },
      { path: '/signin', element: <SignIn /> },
      { path: '/register', element: <Register /> },
      { path: '/reset', element: <Reset /> },
      {
        path: '/account',
        element: <AccountLayout />,
        children: [
          { index: true, element: <Overview /> },
          { path: 'profile', element: <Profile /> },
          { path: 'addresses', element: <Addresses /> },
          { path: 'notifications', element: <Notifications /> },
          { path: 'orders', element: <OrderHistory /> },
          { path: 'orders/:id', element: <OrderDetail /> },
          { path: 'orders/:id/return', element: <ReturnRequest /> },
          { path: 'returns/:id', element: <RefundStatus /> },
          { path: 'loyalty', element: <Loyalty /> },
          { path: 'payment-methods', element: <PaymentMethods /> },
          { path: 'subscriptions', element: <Subscriptions /> },
          { path: 'alerts', element: <Alerts /> },
          { path: 'gift-cards', element: <GiftCards /> },
          { path: 'agent', element: <MyAgent /> },
        ],
      },
      {
        path: '/b2b',
        element: <B2bLayout />,
        children: [
          { index: true, element: <Company /> },
          { path: 'users', element: <Users /> },
          { path: 'bulk', element: <BulkOrder /> },
          { path: 'catalogue', element: <Catalogue /> },
          { path: 'invoices', element: <Invoices /> },
          { path: 'approvals', element: <Approvals /> },
        ],
      },
      { path: '/about', element: <About /> },
      { path: '/care', element: <CareGuides /> },
      { path: '/care/:id', element: <CareGuide /> },
      { path: '/contact', element: <Contact /> },
      { path: '/faq', element: <Faq /> },
      { path: '/library', element: <Library /> },
      { path: '*', element: <NotFound /> },
    ],
  },
  {
    path: '/pay/:checkoutId',
    element: (
      <>
        <PlayStrip />
        <ProviderPage />
      </>
    ),
  },
  { path: '/maintenance', element: <Maintenance /> },
];

const embedded = (() => {
  try {
    return window.self !== window.top;
  } catch {
    return true;
  }
})();

const router = embedded ? createMemoryRouter(routes) : createHashRouter(routes);

export function Root() {
  return <RouterProvider router={router} />;
}
