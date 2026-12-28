/** The server's words in a refused answer. They tell refusals apart and are never shown to the customer. */

const MAX_WORDS = 500;

/** An operation refuses in plain text, a session route in JSON as `{ status, err }`. '' for any other body, or one that cannot be read. */
export async function refusalIn(response: Response): Promise<string> {
  const body = await response.text().catch(() => '');
  return (errIn(body) ?? (/^text\/plain\b/i.test(response.headers.get('Content-Type') ?? '') ? body : '')).trim().slice(0, MAX_WORDS);
}

function errIn(body: string): string | undefined {
  try {
    const { err } = JSON.parse(body) as { err?: unknown };
    return typeof err === 'string' ? err : undefined;
  } catch {
    return undefined;
  }
}
