import type { RouteObject } from 'react-router';
import { NotFound } from '../app/StateView';
import { Listing } from './Listing';
import { Shell } from './Shell';

export const routes: RouteObject[] = [
  {
    element: <Shell />,
    children: [
      { path: '/', element: <Listing /> },
      { path: '/products', element: <Listing /> },
      { path: '*', element: <NotFound /> },
    ],
  },
];
