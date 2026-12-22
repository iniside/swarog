import type { CareGuideSummary, ContentApi } from './contract/content';
import { respond } from './mock/control';
import { ApiError } from './error';
import { about, guides } from './mock/seed/content';

const summary = ({ id, title, lead, minutes, shape, applies_to }: CareGuideSummary): CareGuideSummary => ({ id, title, lead, minutes, shape, applies_to });

export const content: ContentApi = {
  about: () => respond(() => about),
  guides: () => respond(() => guides.map(summary), []),
  guide: (id) =>
    respond(() => {
      const index = guides.findIndex((g) => g.id === id);
      const guide = guides[index];
      if (!guide) throw new ApiError('NotFound', `No care guide ${id}`);
      const previous = index > 0 ? guides[index - 1] : undefined;
      const next = guides[index + 1];
      return { guide, previous: previous && summary(previous), next: next && summary(next) };
    }),
};
