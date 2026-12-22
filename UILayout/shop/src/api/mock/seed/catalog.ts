import chefKnife from '@kovan/ds/three/models/chef-knife.gltf?url';
import type { Axis, Category, CategoryId, Family, Review, Shape, Source, Spec, Text, Variant } from '../../contract/catalog';
import { extraSpecs } from './catalog-extras';
import { ratingBreakdown, reviewsByFamily } from './catalog-reviews';

const t = (en: string, pl: string): Text => ({ en, pl });

export const categories: Category[] = [
  { id: 'knives', name: t('Knives', 'Noże'), blurb: t('Hand-forged carbon steel, ground thin.', 'Ręcznie kuta stal węglowa, cienko szlifowana.'), shape: 'knife' },
  { id: 'pans', name: t('Pans', 'Patelnie'), blurb: t('Carbon steel that seasons with you.', 'Stal węglowa, która dojrzewa razem z tobą.'), shape: 'pan' },
  { id: 'fire', name: t('Axes and fire tools', 'Siekiery i narzędzia do ognia'), blurb: t('For the woodpile and the hearth.', 'Do drewutni i do paleniska.'), shape: 'axe' },
  { id: 'home', name: t('Home and care', 'Dom i pielęgnacja'), blurb: t('Hooks, holders, oil and sharpening.', 'Haki, świeczniki, olej i ostrzenie.'), shape: 'hook' },
];

const wood: Axis = {
  id: 'wood',
  label: t('Handle wood', 'Drewno rękojeści'),
  options: [
    { value: 'oak', label: t('Smoked oak', 'Dąb wędzony'), price_delta: 0 },
    { value: 'walnut', label: t('Walnut', 'Orzech'), price_delta: 4000 },
    { value: 'ash', label: t('Ash', 'Jesion'), price_delta: -2000 },
  ],
};

const finish: Axis = {
  id: 'finish',
  label: t('Finish', 'Wykończenie'),
  options: [
    { value: 'satin', label: t('Satin', 'Satyna'), price_delta: 0 },
    { value: 'forge', label: t('Forge scale', 'Zgorzelina kuźnicza'), price_delta: 3000 },
  ],
};

const size = (options: [string, string, number][]): Axis => ({
  id: 'size',
  label: t('Size', 'Rozmiar'),
  options: options.map(([value, label, price_delta]) => ({ value, label: t(label, label), price_delta })),
});

function variants(id: string, base: number, axes: Axis[], stockSeed: number, sale = 0): Variant[] {
  let combos: Record<string, string>[] = [{}];
  for (const axis of axes) {
    combos = combos.flatMap((combo) => axis.options.map((option) => ({ ...combo, [axis.id]: option.value })));
  }
  return combos.map((options, index) => {
    const delta = axes.reduce((sum, axis) => sum + (axis.options.find((o) => o.value === options[axis.id])?.price_delta ?? 0), 0);
    const price = base + delta;
    const stock = (stockSeed * 7 + index * 5) % 9;
    const suffix = Object.values(options).join('-');
    return {
      product_id: suffix ? `${id}-${suffix}` : id,
      options,
      price: sale ? Math.round((price * (100 - sale)) / 100 / 100) * 100 : price,
      // The full price held for the 30 days before the reduction, so it was the lowest of them.
      lowest_price: sale ? price : undefined,
      stock: index === 1 && stockSeed % 3 === 0 ? 0 : stock === 0 ? 3 : stock,
    };
  });
}

const steel = (kind: string, kindPl: string, hardness: string, length: string, weight: string): Spec[] => [
  { label: t('Steel', 'Stal'), value: t(kind, kindPl) },
  { label: t('Hardness', 'Twardość'), value: t(hardness, hardness) },
  { label: t('Length', 'Długość'), value: t(length, length) },
  { label: t('Weight', 'Waga'), value: t(weight, weight) },
  { label: t('Made in', 'Wykonano w'), value: t('KOVAN forge, Poland', 'Kuźnia KOVAN, Polska') },
];

const careSteel = t(
  'Wash by hand and dry at once. Carbon steel is not stainless: wipe a thin coat of care oil on the blade after each use. Never put it in a dishwasher. A grey patina is normal and protects the steel.',
  'Myj ręcznie i od razu wytrzyj do sucha. Stal węglowa nie jest nierdzewna: po każdym użyciu przetrzyj ostrze cienką warstwą oleju. Nigdy nie wkładaj do zmywarki. Szara patyna jest normalna i chroni stal.',
);
const carePan = t(
  'Season before first use: heat a thin film of oil until it smokes, then cool. Rinse with hot water, no soap for the first weeks, and dry on the flame. Safe on gas, induction and open fire. Not for the dishwasher.',
  'Wypal przed pierwszym użyciem: rozgrzej cienką warstwę oleju aż zacznie dymić, potem ostudź. Płucz gorącą wodą, przez pierwsze tygodnie bez detergentu, i susz na ogniu. Do gazu, indukcji i ognia. Nie do zmywarki.',
);
const careIron = t(
  'Indoor use needs no care. Outdoors, rub with care oil twice a year. Surface rust wipes off with oil and a cloth.',
  'W domu nie wymaga pielęgnacji. Na zewnątrz przetrzyj olejem dwa razy w roku. Nalot rdzy schodzi szmatką z olejem.',
);

const reviewPool: [string, number, string, string, boolean][] = [
  ['Marta K.', 5, 'Holds an edge for weeks. The balance sits right at the pinch.', 'Trzyma ostrość tygodniami. Wyważenie dokładnie w chwycie.', true],
  ['Tomasz W.', 5, 'Arrived oiled and wrapped in paper, with a note from the smith.', 'Przyszedł naoliwiony, w papierze, z notką od kowala.', false],
  ['Anna B.', 4, 'Beautiful work. It does patina fast, as the care guide says.', 'Piękna robota. Patynuje szybko, tak jak pisze instrukcja.', true],
  ['Piotr Z.', 5, 'Bought as a gift with engraving. The letters are crisp.', 'Kupiony na prezent z grawerem. Litery są ostre.', false],
  ['Ewa M.', 4, 'Heavier than I expected, in a good way.', 'Cięższy niż myślałam, w dobrym sensie.', false],
];

function reviews(id: string, seed: number): Review[] {
  return [0, 1, 2].map((n) => {
    const [author, rating, en, pl, with_photo] = reviewPool[(seed + n) % reviewPool.length]!;
    return { id: `${id}-r${n}`, author, rating, text: t(en, pl), verified: true, with_photo };
  });
}

interface Def {
  id: string;
  category: CategoryId;
  shape: Shape;
  name: Text;
  tagline: Text;
  description: Text;
  base: number;
  axes: Axis[];
  specs: Spec[];
  care: Text;
  rating: number;
  count: number;
  tags: string[];
  source?: Source;
  kind?: 'product' | 'service';
  badge?: Text;
  sale?: number;
  engravable?: boolean;
}

const defs: Def[] = [
  { id: 'chef-210', category: 'knives', shape: 'knife', name: t('Chef knife 210', 'Nóż szefa 210'), tagline: t('The one knife for most of the work.', 'Jeden nóż do większości pracy.'), description: t('A 210 mm gyuto profile forged from one bar of carbon steel, ground thin behind the edge.', 'Profil gyuto 210 mm kuty z jednego pręta stali węglowej, cienko zeszlifowany za krawędzią.'), base: 68900, axes: [wood, finish], specs: steel('C105 carbon steel', 'Stal węglowa C105', '61 HRC', '210 mm', '185 g'), care: careSteel, rating: 4.9, count: 212, tags: ['cook', 'gift', 'everyday'], badge: t('Bestseller', 'Bestseller'), engravable: true },
  { id: 'santoku-165', category: 'knives', shape: 'knife', name: t('Santoku 165', 'Santoku 165'), tagline: t('Short, flat and quick on vegetables.', 'Krótki, płaski i szybki do warzyw.'), description: t('A flatter edge and a low tip for push cuts on a small board.', 'Bardziej płaska krawędź i niski czubek do cięcia pchanego na małej desce.'), base: 54900, axes: [wood], specs: steel('C105 carbon steel', 'Stal węglowa C105', '61 HRC', '165 mm', '150 g'), care: careSteel, rating: 4.8, count: 96, tags: ['cook', 'vegetables', 'gift'], engravable: true },
  { id: 'paring-90', category: 'knives', shape: 'knife', name: t('Paring knife 90', 'Nóż do obierania 90'), tagline: t('For the work in the hand.', 'Do pracy w dłoni.'), description: t('A small pointed blade for peeling, coring and trimming.', 'Małe spiczaste ostrze do obierania, drążenia i przycinania.'), base: 24900, axes: [wood], specs: steel('C75 carbon steel', 'Stal węglowa C75', '59 HRC', '90 mm', '60 g'), care: careSteel, rating: 4.7, count: 58, tags: ['cook', 'small', 'gift-under-300'], engravable: true },
  { id: 'bread-240', category: 'knives', shape: 'knife', name: t('Bread knife 240', 'Nóż do chleba 240'), tagline: t('Hand-filed teeth for hard crust.', 'Ręcznie piłowane zęby do twardej skórki.'), description: t('Long, stiff and serrated by hand, for sourdough and roasts.', 'Długi, sztywny i ząbkowany ręcznie, do chleba na zakwasie i pieczeni.'), base: 49900, axes: [wood], specs: steel('C75 carbon steel', 'Stal węglowa C75', '58 HRC', '240 mm', '210 g'), care: careSteel, rating: 4.6, count: 41, tags: ['bread', 'cook'], sale: 15, engravable: true },
  { id: 'cleaver-180', category: 'knives', shape: 'knife', name: t('Cleaver 180', 'Tasak 180'), tagline: t('Weight that does the cutting.', 'Ciężar, który tnie za ciebie.'), description: t('A tall, heavy blade for bones, squash and smashing garlic.', 'Wysokie, ciężkie ostrze do kości, dyni i miażdżenia czosnku.'), base: 59900, axes: [wood], specs: steel('C60 carbon steel', 'Stal węglowa C60', '57 HRC', '180 mm', '420 g'), care: careSteel, rating: 4.7, count: 33, tags: ['cook', 'heavy'], engravable: true },
  { id: 'pan-carbon', category: 'pans', shape: 'pan', name: t('Carbon-steel pan', 'Patelnia ze stali węglowej'), tagline: t('Sears like cast iron, half the weight.', 'Smaży jak żeliwo, waży połowę.'), description: t('Spun and hammered from 3 mm carbon steel with a riveted forged handle.', 'Wyoblana i kuta ze stali węglowej 3 mm, z nitowaną kutą rączką.'), base: 38900, axes: [size([['24', '24 cm', 0], ['28', '28 cm', 6000], ['32', '32 cm', 12000]])], specs: [{ label: t('Material', 'Materiał'), value: t('3 mm carbon steel', 'Stal węglowa 3 mm') }, { label: t('Heat sources', 'Źródła ciepła'), value: t('Gas, induction, oven, open fire', 'Gaz, indukcja, piekarnik, ogień') }, { label: t('Dishwasher', 'Zmywarka'), value: t('No', 'Nie') }, { label: t('Weight (28 cm)', 'Waga (28 cm)'), value: t('1.6 kg', '1,6 kg') }], care: carePan, rating: 4.8, count: 174, tags: ['cook', 'induction', 'gift'], badge: t('New batch', 'Nowa partia') },
  { id: 'pan-crepe', category: 'pans', shape: 'pan', name: t('Crêpe pan 26', 'Patelnia do naleśników 26'), tagline: t('A low rim and an even heat.', 'Niski rant i równe ciepło.'), description: t('Thin, flat and quick to heat for crêpes, pancakes and flatbread.', 'Cienka, płaska i szybko się nagrzewa: do naleśników, placków i podpłomyków.'), base: 27900, axes: [], specs: [{ label: t('Material', 'Materiał'), value: t('2.5 mm carbon steel', 'Stal węglowa 2,5 mm') }, { label: t('Diameter', 'Średnica'), value: t('26 cm', '26 cm') }, { label: t('Dishwasher', 'Zmywarka'), value: t('No', 'Nie') }], care: carePan, rating: 4.6, count: 49, tags: ['cook', 'gift-under-300'] },
  { id: 'pan-fire', category: 'pans', shape: 'pan', name: t('Fire skillet with long handle', 'Patelnia ogniskowa z długą rączką'), tagline: t('Cook over the coals, stand back.', 'Gotuj na żarze, stój z daleka.'), description: t('A deep skillet on a 70 cm forged handle for campfire cooking.', 'Głęboka patelnia na kutej rączce 70 cm do gotowania na ognisku.'), base: 45900, axes: [], specs: [{ label: t('Material', 'Materiał'), value: t('3 mm carbon steel', 'Stal węglowa 3 mm') }, { label: t('Handle', 'Rączka'), value: t('70 cm, forged', '70 cm, kuta') }], care: carePan, rating: 4.9, count: 27, tags: ['outdoor', 'fire', 'gift'] },
  { id: 'axe-splitting', category: 'fire', shape: 'axe', name: t('Splitting axe', 'Siekiera rozłupująca'), tagline: t('A wedge that opens the log.', 'Klin, który otwiera kłodę.'), description: t('A 1.6 kg convex head on a straight handle for splitting firewood.', 'Głowica 1,6 kg o wypukłym profilu na prostym stylisku do rąbania drewna.'), base: 72900, axes: [wood], specs: [{ label: t('Head', 'Głowica'), value: t('1.6 kg, C60 steel', '1,6 kg, stal C60') }, { label: t('Handle', 'Stylisko'), value: t('70 cm', '70 cm') }, { label: t('Sheath', 'Pokrowiec'), value: t('Vegetable-tanned leather', 'Skóra garbowana roślinnie') }], care: careSteel, rating: 4.9, count: 88, tags: ['outdoor', 'wood', 'gift'], badge: t('Drop', 'Drop'), engravable: true },
  { id: 'hatchet', category: 'fire', shape: 'axe', name: t('Hatchet', 'Toporek'), tagline: t('Kindling, carving and the trail.', 'Podpałka, struganie i szlak.'), description: t('A 600 g head on a 38 cm handle that rides on a belt.', 'Głowica 600 g na stylisku 38 cm, do noszenia przy pasie.'), base: 46900, axes: [wood], specs: [{ label: t('Head', 'Głowica'), value: t('600 g, C60 steel', '600 g, stal C60') }, { label: t('Handle', 'Stylisko'), value: t('38 cm', '38 cm') }], care: careSteel, rating: 4.8, count: 64, tags: ['outdoor', 'gift', 'small'], engravable: true },
  { id: 'fire-poker', category: 'fire', shape: 'tool', name: t('Fire poker', 'Pogrzebacz'), tagline: t('One bar, twisted and drawn.', 'Jeden pręt, skręcony i wyciągnięty.'), description: t('A 75 cm poker with a hook and a ring for hanging.', 'Pogrzebacz 75 cm z hakiem i kółkiem do zawieszenia.'), base: 18900, axes: [], specs: [{ label: t('Length', 'Długość'), value: t('75 cm', '75 cm') }, { label: t('Material', 'Materiał'), value: t('Mild steel, waxed', 'Stal miękka, woskowana') }], care: careIron, rating: 4.7, count: 39, tags: ['fire', 'home', 'gift-under-300'] },
  { id: 'fire-tongs', category: 'fire', shape: 'tool', name: t('Log tongs', 'Szczypce do drewna'), tagline: t('Move a burning log with one hand.', 'Przełóż płonące polano jedną ręką.'), description: t('Sprung tongs made by a partner smithy and finished at KOVAN.', 'Sprężyste szczypce z zaprzyjaźnionej kuźni, wykończone w KOVAN.'), base: 22900, axes: [], specs: [{ label: t('Length', 'Długość'), value: t('60 cm', '60 cm') }, { label: t('Ships from', 'Wysyłka z'), value: t('Partner smithy', 'Kuźnia partnerska') }], care: careIron, rating: 4.5, count: 18, tags: ['fire', 'home'], source: 'partner' },
  { id: 'hook-rail', category: 'home', shape: 'hook', name: t('Hook rail', 'Listwa z hakami'), tagline: t('Five hooks on one forged bar.', 'Pięć haków na jednej kutej listwie.'), description: t('For pans, coats or tools. Comes with black screws.', 'Na patelnie, płaszcze albo narzędzia. W zestawie czarne wkręty.'), base: 21900, axes: [size([['40', '40 cm', 0], ['60', '60 cm', 5000]])], specs: [{ label: t('Load per hook', 'Nośność haka'), value: t('8 kg', '8 kg') }, { label: t('Material', 'Materiał'), value: t('Mild steel, waxed', 'Stal miękka, woskowana') }], care: careIron, rating: 4.7, count: 52, tags: ['home', 'gift-under-300'] },
  { id: 'candle-holder', category: 'home', shape: 'candle', name: t('Candle holder', 'Świecznik'), tagline: t('A square bar, opened at the anvil.', 'Kwadratowy pręt, rozcięty na kowadle.'), description: t('A low holder for a taper candle; each one differs a little.', 'Niski świecznik na świecę stołową; każdy trochę inny.'), base: 12900, axes: [], specs: [{ label: t('Height', 'Wysokość'), value: t('9 cm', '9 cm') }, { label: t('Candle', 'Świeca'), value: t('22 mm taper', 'Stołowa 22 mm') }], care: careIron, rating: 4.8, count: 71, tags: ['home', 'gift', 'gift-under-300', 'small'], engravable: true },
  { id: 'care-oil', category: 'home', shape: 'bottle', name: t('Care oil', 'Olej do pielęgnacji'), tagline: t('Food-safe camellia oil for steel and wood.', 'Olej kameliowy do stali i drewna, bezpieczny dla żywności.'), description: t('One bottle lasts about a year of weekly use.', 'Jedna butelka starcza na około rok cotygodniowego użycia.'), base: 3900, axes: [size([['50', '50 ml', 0], ['100', '100 ml', 2500]])], specs: [{ label: t('Oil', 'Olej'), value: t('Camellia, food-safe', 'Kameliowy, spożywczy') }], care: t('Store away from light.', 'Przechowuj z dala od światła.'), rating: 4.9, count: 143, tags: ['care', 'small', 'gift-under-300'] },
  { id: 'sharpening', category: 'home', shape: 'bottle', kind: 'service', name: t('Sharpening service', 'Usługa ostrzenia'), tagline: t('Send it in, get the factory edge back.', 'Wyślij do nas, odbierz z fabryczną ostrością.'), description: t('We regrind and hone on stones. Return shipping is included.', 'Przeszlifujemy i wygładzimy na kamieniach. Wysyłka zwrotna w cenie.'), base: 6900, axes: [], specs: [{ label: t('Turnaround', 'Czas realizacji'), value: t('5 working days', '5 dni roboczych') }], care: t('No care needed.', 'Nie wymaga pielęgnacji.'), rating: 4.9, count: 37, tags: ['care', 'service'] },
];

const models: Record<string, string> = { 'chef-210': chefKnife };

export const families: Family[] = defs.map((def, index) => {
  const list = reviewsByFamily[def.id] ?? reviews(def.id, index);
  return {
  id: def.id,
  category: def.category,
  shape: def.shape,
  source: def.source ?? 'own',
  kind: def.kind ?? 'product',
  name: def.name,
  tagline: def.tagline,
  description: def.description,
  currency: 'PLN',
  vat_rate: 23,
  axes: def.axes,
  variants: variants(def.id, def.base, def.axes, index + 2, def.sale),
  specs: [...def.specs, ...(extraSpecs[def.id] ?? [])],
  care: def.care,
  rating: def.rating,
  review_count: def.count,
  reviews: list,
  rating_breakdown: ratingBreakdown(def.rating, def.count, list),
  badge: def.badge,
  engravable: def.engravable ?? false,
  tags: def.tags,
  model: models[def.id],
  };
});

export const services = {
  engraving: { product_id: 'svc-engraving', name: t('Engraving', 'Grawer'), price: 4900 },
  gift_wrap: { product_id: 'svc-gift-wrap', name: t('Gift wrap', 'Pakowanie na prezent'), price: 1900 },
};
