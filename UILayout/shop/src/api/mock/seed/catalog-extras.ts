import type { Bundle, Recommendation, Spec, Text } from '../../contract/catalog';

const t = (en: string, pl: string): Text => ({ en, pl });
const row = (label: Text, en: string, pl: string): Spec => ({ label, value: t(en, pl) });

const L = {
  thickness: t('Blade thickness', 'Grubość ostrza'),
  handle: t('Handle wood treatment', 'Obróbka drewna rękojeści'),
  dishwasher: t('Dishwasher', 'Zmywarka'),
  warranty: t('Warranty', 'Gwarancja'),
  origin: t('Made in', 'Wykonano w'),
  heat: t('Heat sources', 'Źródła ciepła'),
  weight: t('Weight', 'Waga'),
  hardness: t('Hardness', 'Twardość'),
  steel: t('Steel', 'Stal'),
  finish: t('Finish', 'Wykończenie'),
};

const forge = (): Spec => row(L.origin, 'KOVAN forge, Poland', 'Kuźnia KOVAN, Polska');
const noDishwasher = (): Spec => row(L.dishwasher, 'No, hand wash only', 'Nie, tylko mycie ręczne');
const woodHandle = (): Spec => row(L.handle, 'Oiled with linseed, finished with beeswax; the oak is smoked first', 'Olej lniany i wosk pszczeli; dąb jest najpierw wędzony');
const warranty = (years: number, note: [string, string]): Spec =>
  row(L.warranty, `${years} years, ${note[0]}`, `${years} ${years >= 5 ? 'lat' : 'lata'}, ${note[1]}`);
const knifeWarranty = () => warranty(5, ['free regrind in the first year', 'w pierwszym roku bezpłatne szlifowanie']);
const panWarranty = () => warranty(10, ['against warping and cracks', 'na wypaczenie i pęknięcia']);
const ironWarranty = () => warranty(5, ['against breakage', 'na złamanie']);
const panHeat = () => row(L.heat, 'Gas, induction, electric, oven, open fire', 'Gaz, indukcja, płyta elektryczna, piekarnik, ogień');

export const extraSpecs: Record<string, Spec[]> = {
  'chef-210': [row(L.thickness, '2.2 mm at the spine, 0.15 mm behind the edge', '2,2 mm przy grzbiecie, 0,15 mm za krawędzią'), woodHandle(), noDishwasher(), knifeWarranty()],
  'santoku-165': [row(L.thickness, '2.0 mm at the spine', '2,0 mm przy grzbiecie'), woodHandle(), noDishwasher(), knifeWarranty()],
  'paring-90': [row(L.thickness, '1.6 mm at the spine', '1,6 mm przy grzbiecie'), woodHandle(), noDishwasher(), knifeWarranty()],
  'bread-240': [row(L.thickness, '2.0 mm, hand-filed serration', '2,0 mm, ręcznie piłowane ząbki'), woodHandle(), noDishwasher(), knifeWarranty()],
  'cleaver-180': [row(L.thickness, '4.5 mm at the spine', '4,5 mm przy grzbiecie'), woodHandle(), noDishwasher(), knifeWarranty()],
  'pan-carbon': [row(t('Seasoning', 'Wypalenie'), 'Waxed against rust, season once at home', 'Woskowana przeciw rdzy, wypal raz w domu'), row(t('Handle', 'Rączka'), 'Forged steel, riveted', 'Kuta stal, nitowana'), forge(), panWarranty()],
  'pan-crepe': [panHeat(), row(L.weight, '1.1 kg', '1,1 kg'), row(t('Rim', 'Rant'), '1.5 cm, flared', '1,5 cm, rozchylony'), forge(), panWarranty()],
  'pan-fire': [row(L.heat, 'Open fire, coals, grill grate; gas at a pinch', 'Ogień, żar, ruszt; awaryjnie gaz'), row(t('Diameter', 'Średnica'), '26 cm', '26 cm'), row(L.weight, '1.9 kg', '1,9 kg'), noDishwasher(), forge(), panWarranty()],
  'axe-splitting': [row(L.hardness, '55 HRC at the bit', '55 HRC na ostrzu'), row(t('Edge', 'Ostrze'), 'Convex wedge for splitting', 'Wypukły klin do łupania'), row(t('Handle treatment', 'Obróbka styliska'), 'Linseed oil, wedged and pinned', 'Olej lniany, klinowane i kołkowane'), row(L.weight, '2.4 kg in total', '2,4 kg w sumie'), forge(), ironWarranty()],
  hatchet: [row(L.hardness, '56 HRC at the bit', '56 HRC na ostrzu'), row(t('Sheath', 'Pokrowiec'), 'Vegetable-tanned leather', 'Skóra garbowana roślinnie'), row(t('Handle treatment', 'Obróbka styliska'), 'Linseed oil, wedged', 'Olej lniany, klinowane'), row(L.weight, '850 g in total', '850 g w sumie'), forge(), ironWarranty()],
  'fire-poker': [row(L.weight, '780 g', '780 g'), row(L.finish, 'Twisted shaft, beeswax', 'Skręcany trzon, wosk pszczeli'), row(t('Hanging', 'Zawieszenie'), 'Loop end, wall hook included', 'Ucho na końcu, hak w zestawie'), forge(), ironWarranty()],
  'fire-tongs': [row(t('Material', 'Materiał'), 'Mild steel, blackened', 'Stal miękka, czerniona'), row(L.weight, '950 g', '950 g'), row(L.origin, 'Partner smithy, Podhale, Poland', 'Kuźnia partnerska, Podhale, Polska'), warranty(2, ['from the partner smithy', 'od kuźni partnerskiej'])],
  'hook-rail': [row(t('Hooks', 'Haki'), 'Five on 40 cm, seven on 60 cm', 'Pięć na 40 cm, siedem na 60 cm'), row(t('Mounting', 'Montaż'), 'Screws and anchors for brick and plasterboard included', 'Śruby i kołki do cegły i płyt gipsowych w zestawie'), row(L.weight, '1.2 kg (40 cm)', '1,2 kg (40 cm)'), forge(), ironWarranty()],
  'candle-holder': [row(t('Material', 'Materiał'), 'Square mild-steel bar, split hot', 'Kwadratowy pręt ze stali miękkiej, rozcięty na gorąco'), row(L.weight, '340 g', '340 g'), row(L.finish, 'Beeswax', 'Wosk pszczeli'), forge(), ironWarranty()],
  'care-oil': [row(t('Use on', 'Do czego'), 'Carbon steel, cast iron, wooden handles and boards', 'Stal węglowa, żeliwo, drewniane rękojeści i deski'), row(t('Food safe', 'Kontakt z żywnością'), 'Yes', 'Tak'), row(t('Shelf life', 'Trwałość'), '24 months after opening', '24 miesiące od otwarcia'), row(t('Bottle', 'Butelka'), 'Amber glass with a dropper', 'Bursztynowe szkło z zakraplaczem'), row(L.origin, 'Bottled at the KOVAN forge, Poland', 'Rozlewany w kuźni KOVAN, Polska'), noDishwasher()],
  sharpening: [row(t('Accepted', 'Przyjmujemy'), 'Any kitchen knife, serrated too; not ceramic', 'Każdy nóż kuchenny, także ząbkowany; bez ceramicznych'), row(t('Price', 'Cena'), 'Per knife', 'Za nóż'), row(t('Edge angle', 'Kąt ostrza'), '15° per side unless you ask otherwise', '15° na stronę, chyba że poprosisz inaczej'), row(t('Shipping', 'Wysyłka'), 'Parcel locker code by email, both ways included', 'Kod do paczkomatu mailem, wysyłka w obie strony w cenie'), row(t('Includes', 'W cenie'), 'Chip repair, oiling, care note', 'Naprawa wyszczerbień, olejowanie, notka o pielęgnacji'), row(L.warranty, 'Free resharpen if the edge disappoints within 30 days', 'Bezpłatne ponowne ostrzenie, jeśli ostrze rozczaruje w ciągu 30 dni')],
};

type R = Recommendation;
const rec = (family_id: string, kind: R['kind'], en: string, pl: string): R => ({ family_id, kind, reason: t(en, pl) });

const oil = () => rec('care-oil', 'goes_with', 'Carbon steel needs oil after washing.', 'Stal węglowa potrzebuje oleju po myciu.');
const sharpen = () => rec('sharpening', 'goes_with', 'Send it in once a year and get the first edge back.', 'Raz w roku wyślij go do nas, a odzyska pierwszą ostrość.');
const rail = (what: [string, string]) => rec('hook-rail', 'goes_with', `${what[0]} hangs by its handle and dries in the air.`, `${what[1]} wisi za rączkę i schnie na powietrzu.`);
const alsoKnife = (id: string, en: string, pl: string) => rec(id, 'also_bought', en, pl);

export const recommendationsByFamily: Record<string, Recommendation[]> = {
  'chef-210': [oil(), sharpen(), alsoKnife('paring-90', 'The small blade for the work the big one is clumsy at.', 'Mały nóż do pracy, przy której duży jest niezgrabny.'), rec('santoku-165', 'similar', 'Shorter and flatter, if you mostly cut vegetables.', 'Krótszy i płaski, jeśli kroisz głównie warzywa.'), alsoKnife('bread-240', 'Spares the chef knife from hard crusts.', 'Oszczędza nóż szefa przy twardej skórce.')],
  'santoku-165': [oil(), sharpen(), rec('chef-210', 'similar', 'Longer blade with a curve for rocking cuts.', 'Dłuższe ostrze z łukiem do cięcia kołyskowego.'), alsoKnife('paring-90', 'Bought together most often for peeling.', 'Najczęściej kupowany razem, do obierania.')],
  'paring-90': [oil(), sharpen(), alsoKnife('chef-210', 'The knife most people pair it with.', 'Nóż, z którym najczęściej idzie w parze.'), alsoKnife('candle-holder', 'A small gift that goes in the same parcel.', 'Mały prezent, który zmieści się w tej samej paczce.')],
  'bread-240': [oil(), rec('sharpening', 'goes_with', 'We resharpen serrated edges tooth by tooth.', 'Ostrzymy ząbki jeden po drugim.'), alsoKnife('chef-210', 'Most bread-knife buyers already own it or add it.', 'Większość kupujących nóż do chleba już go ma albo dokłada.'), rec('cleaver-180', 'similar', 'Another long blade for the heavy jobs.', 'Kolejne długie ostrze do ciężkiej roboty.')],
  'cleaver-180': [oil(), sharpen(), rec('hook-rail', 'goes_with', 'A heavy blade is safer on the wall than in a drawer.', 'Ciężkie ostrze bezpieczniej trzymać na ścianie niż w szufladzie.'), rec('chef-210', 'similar', 'Lighter, for the fine work after the cleaver.', 'Lżejszy, do precyzji po tasaku.')],
  'pan-carbon': [oil(), rail(['The pan', 'Patelnia']), rec('pan-crepe', 'also_bought', 'The same steel with a low rim for crêpes.', 'Ta sama stal z niskim rantem do naleśników.'), rec('pan-fire', 'similar', 'The outdoor sister, with a 70 cm handle.', 'Siostra na zewnątrz, z rączką 70 cm.'), alsoKnife('chef-210', 'Cooks who buy the pan often add the knife.', 'Kucharze kupujący patelnię często dokładają nóż.')],
  'pan-crepe': [oil(), rail(['The pan', 'Patelnia']), rec('pan-carbon', 'also_bought', 'For searing, the deeper pan does the rest.', 'Do smażenia resztę zrobi głębsza patelnia.'), rec('candle-holder', 'also_bought', 'A small extra for a Sunday table.', 'Drobny dodatek na niedzielny stół.')],
  'pan-fire': [oil(), rail(['The skillet', 'Patelnia']), rec('hatchet', 'also_bought', 'Kindling first, then breakfast.', 'Najpierw rozpałka, potem śniadanie.'), rec('pan-carbon', 'similar', 'The same pan, sized for the hob.', 'Ta sama patelnia, w rozmiarze na płytę.')],
  'axe-splitting': [rec('care-oil', 'goes_with', 'A coat of oil keeps the head from rusting in the woodshed.', 'Warstwa oleju chroni głowicę przed rdzą w drewutni.'), rec('hatchet', 'also_bought', 'Split with the axe, make kindling with the hatchet.', 'Łup siekierą, rozpałkę rób toporkiem.'), rec('fire-poker', 'also_bought', 'From the woodpile to the hearth.', 'Z drewutni prosto do paleniska.'), rec('sharpening', 'goes_with', 'We sharpen axes too, once a season.', 'Siekiery też ostrzymy, raz na sezon.')],
  hatchet: [rec('care-oil', 'goes_with', 'Wipe the head with oil after a wet trip.', 'Po mokrym wyjeździe przetrzyj głowicę olejem.'), rec('axe-splitting', 'similar', 'The big brother, for splitting rounds.', 'Starszy brat, do łupania kłód.'), rec('pan-fire', 'also_bought', 'The other half of a campfire kit.', 'Druga połowa ogniskowego zestawu.'), rec('sharpening', 'goes_with', 'A field edge, restored in five days.', 'Ostrze po szlaku, odnowione w pięć dni.')],
  'fire-poker': [rec('candle-holder', 'also_bought', 'The same bar stock, the same wax finish.', 'Ten sam pręt i to samo woskowane wykończenie.'), rec('hook-rail', 'goes_with', 'Hangs by its loop beside the hearth.', 'Wisi za ucho przy palenisku.'), rec('axe-splitting', 'also_bought', 'For the logs it will move.', 'Do polan, które będzie przesuwał.'), rec('care-oil', 'goes_with', 'Refresh the wax with a drop of oil each winter.', 'Co zimę odśwież wosk kroplą oleju.')],
  'fire-tongs': [rec('fire-poker', 'similar', 'Our own forged poker; it ships in a separate order.', 'Nasz własny kuty pogrzebacz; idzie w osobnym zamówieniu.'), rec('axe-splitting', 'also_bought', 'Often bought for the same fireplace.', 'Często kupowana do tego samego kominka.'), rec('candle-holder', 'also_bought', 'More iron for the room by the fire.', 'Więcej żelaza w pokoju przy kominku.'), rec('hook-rail', 'goes_with', 'Somewhere to hang them by the hearth.', 'Miejsce, by zawiesić je przy palenisku.')],
  'hook-rail': [rec('pan-carbon', 'goes_with', 'Made to hang from it by the handle.', 'Zrobiona, by wisieć na niej za rączkę.'), rec('pan-crepe', 'goes_with', 'Its loop fits the hooks.', 'Jej uchwyt pasuje do haków.'), rec('fire-poker', 'also_bought', 'The same mild steel, the same wax.', 'Ta sama stal miękka, ten sam wosk.'), rec('candle-holder', 'also_bought', 'Matches the rail on a shelf below.', 'Pasuje do listwy na półce niżej.')],
  'candle-holder': [rec('hook-rail', 'also_bought', 'Same bar, same finish, for the wall.', 'Ten sam pręt i wykończenie, na ścianę.'), rec('fire-poker', 'also_bought', 'For the room with the fire.', 'Do pokoju z kominkiem.'), rec('paring-90', 'also_bought', 'Another small gift people pair it with.', 'Kolejny mały prezent, z którym często idzie w parze.'), rec('care-oil', 'goes_with', 'A drop of oil if it lives near a steamy kitchen.', 'Kropla oleju, jeśli stoi blisko parującej kuchni.')],
  'care-oil': [rec('chef-210', 'goes_with', 'The knife most people bought it for.', 'Nóż, do którego najczęściej go kupują.'), rec('pan-carbon', 'goes_with', 'Keeps the pan seasoned between fries.', 'Utrzymuje wypalenie patelni między smażeniami.'), rec('axe-splitting', 'goes_with', 'Protects the head through a wet winter.', 'Chroni głowicę przez mokrą zimę.'), rec('sharpening', 'also_bought', 'Oil keeps the edge clean, sharpening brings it back.', 'Olej utrzymuje ostrze w czystości, ostrzenie przywraca ostrość.')],
  sharpening: [oil(), alsoKnife('chef-210', 'If the old knife is beyond saving.', 'Jeśli starego noża nie da się już uratować.'), alsoKnife('paring-90', 'Add a small blade to the same parcel home.', 'Dorzuć mały nóż do tej samej paczki.'), rec('hatchet', 'also_bought', 'We sharpen axes and hatchets too.', 'Ostrzymy też siekiery i toporki.')],
};

export const bundles: Bundle[] = [
  { id: 'cooks-start', name: t("Cook's start", 'Start kucharza'), blurb: t('The chef knife, the oil that keeps it and a first sharpening, together for less.', 'Nóż szefa, olej, który go chroni, i pierwsze ostrzenie, razem taniej.'), product_ids: ['chef-210-oak-satin', 'care-oil-50', 'sharpening'], discount_percent: 8 },
  { id: 'pan-pair', name: t('Pan pair', 'Para patelni'), blurb: t('A 28 cm pan for searing, the crêpe pan for Sunday and enough oil for a year.', 'Patelnia 28 cm do smażenia, naleśnikowa na niedzielę i olej na cały rok.'), product_ids: ['pan-carbon-28', 'pan-crepe', 'care-oil-100'], discount_percent: 10 },
  { id: 'knife-trio', name: t('Walnut trio', 'Orzechowe trio'), blurb: t('Chef, paring and bread knives with matching walnut handles.', 'Nóż szefa, do obierania i do chleba w pasujących orzechowych rękojeściach.'), product_ids: ['chef-210-walnut-satin', 'paring-90-walnut', 'bread-240-walnut'], discount_percent: 12 },
  { id: 'woodpile', name: t('Woodpile set', 'Zestaw do drewutni'), blurb: t('Split with the axe, make kindling with the hatchet, oil both before winter.', 'Łup siekierą, rozpałkę rób toporkiem, oba naoliw przed zimą.'), product_ids: ['axe-splitting-ash', 'hatchet-ash', 'care-oil-50'], discount_percent: 8 },
  { id: 'hearth-home', name: t('Hearth and home', 'Kominek i dom'), blurb: t('Poker, candle holder and a rail to hang it all, in one wax finish.', 'Pogrzebacz, świecznik i listwa, by wszystko zawiesić, w jednym woskowanym wykończeniu.'), product_ids: ['fire-poker', 'candle-holder', 'hook-rail-40'], discount_percent: 6 },
];
