export class ApiError extends Error {
  constructor(
    public kind: 'NotFound' | 'Invalid' | 'Conflict' | 'Unavailable',
    message: string,
  ) {
    super(message);
  }
}

export type Fault = 'none' | 'empty' | 'unavailable' | 'slow';

export const mockControl = {
  latencyMs: 250,
  fault: 'none' as Fault,
};

export async function respond<T>(value: () => T, empty?: T): Promise<T> {
  const wait = mockControl.fault === 'slow' ? 4000 : mockControl.latencyMs;
  await new Promise((resolve) => setTimeout(resolve, wait));
  if (mockControl.fault === 'unavailable') throw new ApiError('Unavailable', 'The shop backend did not answer.');
  if (mockControl.fault === 'empty' && empty !== undefined) return empty;
  return value();
}
