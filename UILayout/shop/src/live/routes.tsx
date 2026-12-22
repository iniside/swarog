import type { RouteObject } from 'react-router';
import { NotFound } from '../app/StateView';
import { Account } from './account/Account';
import { Register } from './account/Register';
import { SignIn } from './account/SignIn';
import { Listing } from './Listing';
import { Product } from './Product';
import { Shell } from './Shell';

export const routes: RouteObject[] = [
  {
    element: <Shell />,
    children: [
      { path: '/', element: <Listing /> },
      { path: '/products', element: <Listing /> },
      { path: '/product/:id', element: <Product /> },
      { path: '/signin', element: <SignIn /> },
      { path: '/register', element: <Register /> },
      { path: '/account', element: <Account /> },
      { path: '*', element: <NotFound /> },
    ],
  },
];
