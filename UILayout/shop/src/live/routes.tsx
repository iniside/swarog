import { Navigate } from 'react-router';
import type { RouteObject } from 'react-router';
import { NotFound } from '../app/StateView';
import { Account, Overview } from './account/Account';
import { AddressesPage } from './account/AddressesPage';
import { ForgotPage } from './account/ForgotPage';
import { ResetPage } from './account/ResetPage';
import { InvitationPage } from './account/InvitationPage';
import { VerifyPage } from './account/VerifyPage';
import { BulkOrderPage } from './account/BulkOrderPage';
import { CompanyOrderPage } from './account/CompanyOrderPage';
import { CompanyPage } from './account/CompanyPage';
import { AnyRequestPage } from './account/CompanyRequestPage';
import { CompanyRequestsPage } from './account/CompanyRequests';
import { DeletePage } from './account/DeletePage';
import { GiftCardsPage } from './account/GiftCardsPage';
import { Goodbye } from './account/Goodbye';
import { OrdersPage } from './account/OrdersPage';
import { PointsPage } from './account/PointsPage';
import { PasswordPage } from './account/PasswordPage';
import { RequestsPage } from './account/RequestsPage';
import { SessionsPage } from './account/SessionsPage';
import { PaymentMethodsPage } from './account/PaymentMethodsPage';
import { PriceTablePage } from './account/PriceTablePage';
import { SubscriptionsPage } from './account/SubscriptionsPage';
import { ProfilePage } from './account/ProfilePage';
import { Register } from './account/Register';
import { SignIn } from './account/SignIn';
import { CartPage } from './CartPage';
import { AlertsPage } from './AlertsPage';
import { AddressStep } from './checkout/AddressStep';
import { DeliveryStep } from './checkout/DeliveryStep';
import { RequestCheckout } from './checkout/RequestCheckout';
import { ReviewStep } from './checkout/ReviewStep';
import { StartPage } from './checkout/StartPage';
import { Listing } from './Listing';
import { OrderPage } from './OrderPage';
import { Product } from './Product';
import { Shell } from './Shell';
import { SubscribePage } from './SubscribePage';
import { StopAlertsPage } from './StopAlertsPage';
import { WishlistPage } from './WishlistPage';

export const routes: RouteObject[] = [
  {
    element: <Shell />,
    children: [
      { path: '/', element: <Listing /> },
      { path: '/products', element: <Listing /> },
      { path: '/product/:id', element: <Product /> },
      { path: '/cart', element: <CartPage /> },
      { path: '/wishlist', element: <WishlistPage /> },
      { path: '/checkout', element: <StartPage /> },
      { path: '/checkout/address', element: <AddressStep /> },
      { path: '/checkout/delivery', element: <DeliveryStep /> },
      { path: '/checkout/review', element: <ReviewStep /> },
      {
        path: '/checkout/request/:companyId/:id',
        element: <RequestCheckout />,
        children: [
          { index: true, element: <Navigate to="delivery" replace /> },
          { path: 'products', element: <CartPage /> },
          { path: 'delivery', element: <DeliveryStep /> },
          { path: 'address', element: <AddressStep /> },
          { path: 'review', element: <ReviewStep /> },
        ],
      },
      { path: '/subscribe/:id', element: <SubscribePage /> },
      { path: '/orders/:id', element: <OrderPage /> },
      { path: '/signin', element: <SignIn /> },
      { path: '/register', element: <Register /> },
      { path: '/forgot', element: <ForgotPage /> },
      { path: '/reset', element: <ResetPage /> },
      { path: '/verify', element: <VerifyPage /> },
      { path: '/invitation', element: <InvitationPage /> },
      { path: '/goodbye', element: <Goodbye /> },
      { path: '/stop-alerts', element: <StopAlertsPage /> },
      {
        path: '/account',
        element: <Account />,
        children: [
          { index: true, element: <Overview /> },
          { path: 'orders', element: <OrdersPage /> },
          { path: 'company', element: <CompanyPage /> },
          { path: 'company/bulk', element: <BulkOrderPage /> },
          { path: 'company/prices', element: <PriceTablePage /> },
          { path: 'company/requests', element: <RequestsPage /> },
          { path: 'company/:companyId/requests', element: <CompanyRequestsPage /> },
          { path: 'company/:companyId/requests/:id', element: <AnyRequestPage /> },
          { path: 'company/:companyId/orders/:id', element: <CompanyOrderPage /> },
          { path: 'alerts', element: <AlertsPage /> },
          { path: 'profile', element: <ProfilePage /> },
          { path: 'addresses', element: <AddressesPage /> },
          { path: 'payment-methods', element: <PaymentMethodsPage /> },
          { path: 'subscriptions', element: <SubscriptionsPage /> },
          { path: 'loyalty', element: <PointsPage /> },
          { path: 'gift-cards', element: <GiftCardsPage /> },
          { path: 'sessions', element: <SessionsPage /> },
          { path: 'password', element: <PasswordPage /> },
          { path: 'delete', element: <DeletePage /> },
        ],
      },
      { path: '*', element: <NotFound /> },
    ],
  },
];
