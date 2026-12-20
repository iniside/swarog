import { helpText } from '../../i18n/help';
import type { DemoState } from '../types';

const { en, pl } = { en: helpText.en.demo, pl: helpText.pl.demo };
const group = { en: en.group, pl: pl.group };

const entries: [string, keyof typeof en, string][] = [
  ['info-about', 'about', '/about'],
  ['info-care', 'care', '/care'],
  ['info-care-guide', 'careGuide', '/care/carbon-steel-knives'],
  ['info-care-missing', 'careMissing', '/care/unknown-guide'],
  ['info-contact', 'contact', '/contact'],
  ['info-contact-sent', 'contactSent', '/contact?sent=1'],
  ['info-faq', 'faq', '/faq'],
  ['info-faq-hits', 'faqHits', '/faq?q=blik'],
  ['info-faq-none', 'faqNone', '/faq?q=dragon'],
  ['info-404', 'notFound', '/this-page-does-not-exist'],
  ['info-maintenance', 'maintenance', '/maintenance'],
  ['info-library', 'library', '/library'],
];

export const infoStates: DemoState[] = entries.map(([id, key, path]) => ({ id, group, label: { en: en[key], pl: pl[key] }, path }));
