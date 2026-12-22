export class ApiError extends Error {
  constructor(
    public kind: 'NotFound' | 'Invalid' | 'Conflict' | 'Unavailable',
    message: string,
  ) {
    super(message);
  }
}
