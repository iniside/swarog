export class ApiError extends Error {
  constructor(
    public kind: 'NotFound' | 'Invalid' | 'Conflict' | 'Unavailable',
    message: string,
    /** The HTTP status, when a server answered. */
    public status?: number,
    /** The server's words for the refusal, when it gave any. */
    public reason = '',
  ) {
    super(message);
  }
}
