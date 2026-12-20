import type { Bundle, Purchase, Quote } from '../../contract/browse';
import type { CategoryId, Text } from '../../contract/catalog';

const t = (en: string, pl: string): Text => ({ en, pl });

export const dropSeed = {
  id: 'drop-2026-51',
  family_id: 'axe-splitting',
  title: t('Twelve splitting axes from one billet', 'Dwanaście siekier z jednego kęsa'),
  lead: t(
    'Forged on Tuesday, ground on Wednesday, hafted in ash on Thursday. Each head carries the smith’s mark and the batch number.',
    'Kute we wtorek, szlifowane w środę, osadzone na jesionie w czwartek. Każda głowica nosi znak kowala i numer partii.',
  ),
  batch: 12,
  left: 4,
  opened_hours_ago: 46,
  closes_in_hours: 26,
  next_batch: t('The next batch is forged in six weeks.', 'Następna partia wyjdzie z kuźni za sześć tygodni.'),
};

export const purchases: Purchase[] = [
  { id: 'p1', name: 'Marta', from: t('from Gdańsk', 'z Gdańska'), female: true, family_id: 'santoku-165', minutes_ago: 20 },
  { id: 'p2', name: 'Jakub', from: t('from Kraków', 'z Krakowa'), female: false, family_id: 'pan-carbon', minutes_ago: 34 },
  { id: 'p3', name: 'Zofia', from: t('from Poznań', 'z Poznania'), female: true, family_id: 'care-oil', minutes_ago: 41 },
  { id: 'p4', name: 'Krzysztof', from: t('from Wrocław', 'z Wrocławia'), female: false, family_id: 'axe-splitting', minutes_ago: 58 },
  { id: 'p5', name: 'Hanna', from: t('from Lublin', 'z Lublina'), female: true, family_id: 'chef-210', minutes_ago: 72 },
  { id: 'p6', name: 'Michał', from: t('from Białystok', 'z Białegostoku'), female: false, family_id: 'hook-rail', minutes_ago: 95 },
];

export const quotes: Quote[] = [
  { id: 'q1', author: 'Tomasz W.', city: 'Łódź', rating: 5, family_id: 'chef-210', text: t('Arrived oiled and wrapped in paper, with a note from the smith.', 'Przyszedł naoliwiony, w papierze, z notką od kowala.') },
  { id: 'q2', author: 'Anna B.', city: 'Toruń', rating: 5, family_id: 'pan-carbon', text: t('Three months in and the pan is black and slick. Eggs slide.', 'Po trzech miesiącach patelnia jest czarna i gładka. Jajka same zjeżdżają.') },
  { id: 'q3', author: 'Ewa M.', city: 'Rzeszów', rating: 4, family_id: 'hatchet', text: t('Heavier than I expected, in a good way. It bites and does not bounce.', 'Cięższy niż myślałam, w dobrym sensie. Wchodzi w drewno i nie odbija.') },
];

export const forgedThisMonth = 318;

export const pairings: Record<CategoryId, string[]> = {
  knives: ['care-oil', 'sharpening', 'hook-rail'],
  pans: ['care-oil', 'hook-rail', 'pan-crepe'],
  fire: ['fire-poker', 'care-oil', 'hatchet'],
  home: ['candle-holder', 'care-oil', 'fire-poker'],
};

export const restocked = ['pan-crepe', 'hatchet', 'paring-90'];

export const popular = ['chef-210', 'pan-carbon', 'santoku-165', 'hatchet'];

export const bundleSeeds: (Bundle & { for: CategoryId[] })[] = [
  {
    id: 'b-oil',
    for: ['knives', 'pans', 'fire'],
    title: t('Add care oil and save 20%', 'Dodaj olej i zaoszczędź 20%'),
    body: t('Carbon steel wants a thin coat after each wash. One bottle lasts about a year.', 'Stal węglowa potrzebuje cienkiej warstwy po każdym myciu. Butelka starcza na około rok.'),
    add_product_id: 'care-oil-50',
    percent: 20,
  },
  {
    id: 'b-sharpen',
    for: ['knives'],
    title: t('First sharpening at 30% off', 'Pierwsze ostrzenie 30% taniej'),
    body: t('Send the knife back in a year and we restore the edge on stones.', 'Odeślij nóż za rok, a przywrócimy krawędź na kamieniach.'),
    add_product_id: 'sharpening',
    percent: 30,
  },
];

export const suggestedIntents: Text[] = [
  t('A gift for my father under 400 zł who cooks a lot', 'Prezent dla taty do 400 zł, który dużo gotuje'),
  t('Something for the fireplace', 'Coś do kominka'),
  t('A pan that works on induction', 'Patelnia na indukcję'),
  t('A small present under 150 zł', 'Mały prezent do 150 zł'),
];
