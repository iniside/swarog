/** An idempotency key. As text and not `crypto.randomUUID`, which an insecure origin lacks. */
export const newKey = () => [...crypto.getRandomValues(new Uint8Array(16))].map((byte) => byte.toString(16).padStart(2, '0')).join('');
