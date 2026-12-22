import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { createHashRouter, RouterProvider } from 'react-router';
import '@kovan/ds/fonts';
import { watchMailLinks } from './account/mailLink';
import { routes } from './routes';
import '../styles.css';

// First: a mailed token leaves the address before anything renders or loads.
watchMailLinks();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <RouterProvider router={createHashRouter(routes)} />
  </StrictMode>,
);
