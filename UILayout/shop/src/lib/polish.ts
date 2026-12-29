/** The form of a Polish noun for a whole number. */
export const polish = (count: number, one: string, few: string, many: string) => {
  const kind = new Intl.PluralRules('pl-PL').select(count);
  return kind === 'one' ? one : kind === 'few' ? few : many;
};
