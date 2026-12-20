import type { CategoryId, Shape, Text } from './catalog';

export interface ProcessStep {
  title: Text;
  body: Text;
  shape: Shape;
  caption: Text;
}

export interface Person {
  name: string;
  role: Text;
  bio: Text;
}

export interface Stat {
  value: Text;
  label: Text;
}

export interface PlatformNote {
  title: Text;
  body: Text;
  points: Text[];
  hoodHint: Text;
}

export interface AboutPage {
  eyebrow: Text;
  title: Text;
  lead: Text;
  story: Text[];
  whySteelTitle: Text;
  whySteel: Text[];
  process: ProcessStep[];
  people: Person[];
  stats: Stat[];
  platform: PlatformNote;
}

export interface CareStep {
  title: Text;
  body: Text;
}

export interface FaqEntry {
  id: string;
  question: Text;
  answer: Text;
}

export interface CareGuideDoc {
  id: string;
  title: Text;
  lead: Text;
  minutes: number;
  shape: Shape;
  steps: CareStep[];
  dos: Text[];
  donts: Text[];
  faq: FaqEntry[];
  related: string[];
  applies_to: CategoryId[];
}

export type CareGuideSummary = Pick<CareGuideDoc, 'id' | 'title' | 'lead' | 'minutes' | 'shape' | 'applies_to'>;

export interface CareGuideView {
  guide: CareGuideDoc;
  previous?: CareGuideSummary;
  next?: CareGuideSummary;
}

export interface ContentApi {
  about(): Promise<AboutPage>;
  guides(): Promise<CareGuideSummary[]>;
  guide(id: string): Promise<CareGuideView>;
}
