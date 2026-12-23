export class ApiError extends Error {
  constructor(
    public kind: 'NotFound' | 'Invalid' | 'Conflict' | 'Unavailable',
    message: string,
    /** The HTTP status, when a server answered. */
    public status?: number,
  ) {
    super(message);
  }
}
