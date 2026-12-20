import { mockControl } from '../api/mock/control';
import { clock } from '../state/clock';
import { accountStates } from './states/account';
import { agentStates } from './states/agent';
import { b2bStates } from './states/b2b';
import { browseStates } from './states/browse';
import { checkoutStates } from './states/checkout';
import { infoStates } from './states/info';
import { productStates } from './states/product';
import type { DemoState } from './types';

export const demoStates: DemoState[] = [...browseStates, ...productStates, ...checkoutStates, ...accountStates, ...agentStates, ...b2bStates, ...infoStates];

export function enterDemoState(state: DemoState): string {
  mockControl.fault = 'none';
  clock.reset();
  const computed = state.setup?.();
  return typeof computed === 'string' ? computed : state.path;
}
