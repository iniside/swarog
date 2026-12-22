export function fold(text: string): string {
  return [...text.toLowerCase()].map((c) => (c === 'ł' ? 'l' : c.normalize('NFD').replace(/\p{M}/gu, '').charAt(0) || c)).join('');
}
