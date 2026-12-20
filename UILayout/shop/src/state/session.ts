import { create } from 'zustand';
import { persist } from 'zustand/middleware';

export const DEMO_CUSTOMER_ID = 'c-anna';
export const DEMO_B2B_CUSTOMER_ID = 'c-marek';

export interface SessionCustomer {
  id: string;
  name: string;
  email: string;
}

export const demoCustomers: Record<string, SessionCustomer> = {
  'c-anna': { id: 'c-anna', name: 'Anna Kowalska', email: 'anna.kowalska@example.com' },
  'c-marek': { id: 'c-marek', name: 'Marek Nowak', email: 'marek.nowak@bistro-ogien.example' },
  'c-ola': { id: 'c-ola', name: 'Ola Wiśniewska', email: 'ola.wisniewska@example.com' },
};

interface SessionState {
  customer?: SessionCustomer;
  guestEmail?: string;
  signIn: (id?: string) => void;
  signOut: () => void;
  continueAsGuest: (email: string) => void;
}

export const useSession = create<SessionState>()(
  persist(
    (set) => ({
      signIn: (id = DEMO_CUSTOMER_ID) => set({ customer: demoCustomers[id] ?? demoCustomers[DEMO_CUSTOMER_ID], guestEmail: undefined }),
      signOut: () => set({ customer: undefined }),
      continueAsGuest: (guestEmail) => set({ guestEmail }),
    }),
    { name: 'kovan-session' },
  ),
);
