import type { Text } from '../api/contract/catalog';

export interface DemoState {
  id: string;
  group: Text;
  label: Text;
  path: string;
  /** Prepares stores for the state. May return a path computed at run time (it wins over `path`). */
  setup?: () => unknown;
}
