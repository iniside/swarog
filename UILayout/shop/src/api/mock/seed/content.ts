import type { Text } from '../../contract/catalog';
import type { AboutPage, CareGuideDoc } from '../../contract/content';

const t = (en: string, pl: string): Text => ({ en, pl });

export const about: AboutPage = {
  eyebrow: t('About the forge', 'O kuźni'),
  title: t('Two people, one anvil, and steel that rusts if you neglect it', 'Dwie osoby, jedno kowadło i stal, która rdzewieje, gdy się o nią nie dba'),
  lead: t(
    'KOVAN is a small forge in Mogilany, twenty minutes south of Kraków. We make kitchen knives, carbon-steel pans, axes and the iron things a house needs, one batch at a time.',
    'KOVAN to mała kuźnia w Mogilanach, dwadzieścia minut na południe od Krakowa. Robimy noże kuchenne, patelnie ze stali węglowej, siekiery i żelazne drobiazgi, których potrzebuje dom: partia po partii.',
  ),
  story: [
    t(
      'It started in 2014 in a rented barn with a coal forge and a second-hand power hammer. Tomasz had spent ten years as a farrier; Agnieszka was a toolmaker who had grown tired of drawings for parts she never got to hold.',
      'Zaczęło się w 2014 roku w wynajętej stodole, z kuźnią węglową i używanym młotem mechanicznym. Tomasz przez dziesięć lat był kowalem podkuwaczem, a Agnieszka narzędziowcem, którą zmęczyły rysunki części, których nigdy nie trzymała w dłoni.',
    ),
    t(
      'The first knives were for friends who cooked. The friends asked for pans, then for an axe for the allotment, and at some point the barn needed a second hearth. We still make everything under the same roof, and we still sign each blade with a small stamp near the bolster.',
      'Pierwsze noże powstały dla znajomych, którzy gotowali. Znajomi poprosili o patelnie, potem o siekierę na działkę, i w którymś momencie stodoła potrzebowała drugiego paleniska. Wciąż robimy wszystko pod jednym dachem i wciąż sygnujemy każde ostrze małą puncą przy podstawie.',
    ),
    t(
      'We do not run a factory and do not want to. A batch is twenty to forty pieces; when it is gone, it is gone until the next firing.',
      'Nie prowadzimy fabryki i nie chcemy jej prowadzić. Partia to od dwudziestu do czterdziestu sztuk; kiedy się skończy, trzeba poczekać do następnego wypału.',
    ),
  ],
  whySteelTitle: t('Why carbon steel', 'Dlaczego stal węglowa'),
  whySteel: [
    t(
      'Carbon steel takes a finer edge than most stainless steels and is easier to bring back on a stone at home. It is honest about how it is used: it darkens, it records the onions and the lemons, and it tells you when it wants oil.',
      'Stal węglowa przyjmuje drobniejszą krawędź niż większość stali nierdzewnych i łatwiej ją odświeżyć na kamieniu w domu. Jest szczera wobec tego, jak się jej używa: ciemnieje, zapamiętuje cebulę i cytrynę, i daje znać, kiedy potrzebuje oleju.',
    ),
    t(
      'The trade-off is care. Dry it, oil it now and then, never leave it in the sink. Our care guides explain it in a few minutes, and most people find it becomes a habit within a week.',
      'Ceną jest pielęgnacja. Wytrzeć do sucha, czasem naoliwić, nigdy nie zostawiać w zlewie. Nasze poradniki tłumaczą to w kilka minut, a u większości osób po tygodniu staje się to nawykiem.',
    ),
  ],
  process: [
    { shape: 'tool', title: t('Heat', 'Grzanie'), body: t('The bar goes into the coals until it glows the colour of a ripe apricot, about 1100 °C. Too hot and the grain grows coarse; we judge it by eye and check it with a magnet.', 'Pręt trafia w żar, aż rozjarzy się na kolor dojrzałej moreli, około 1100 °C. Za gorący dostaje grubego ziarna, więc oceniamy go na oko i sprawdzamy magnesem.'), caption: t('The hearth at working heat', 'Palenisko w temperaturze pracy') },
    { shape: 'axe', title: t('Hammer', 'Kucie'), body: t('Drawing the blade out, setting the bevels, packing the edge. A chef knife takes about forty heats between the power hammer and the hand hammer.', 'Wyciąganie ostrza, wyznaczanie szlifów, zagęszczanie krawędzi. Nóż szefa to około czterdziestu nagrzań między młotem mechanicznym a ręcznym.'), caption: t('Shaping on the anvil', 'Kształtowanie na kowadle') },
    { shape: 'knife', title: t('Quench', 'Hartowanie'), body: t('After three normalising cycles the blade is heated once more and plunged into warm oil. Then it is tempered twice in the oven so it is hard but never brittle.', 'Po trzech cyklach normalizowania ostrze nagrzewamy jeszcze raz i zanurzamy w ciepłym oleju. Potem dwukrotnie odpuszczamy je w piecu, żeby było twarde, ale nie kruche.'), caption: t('Into the oil', 'Do oleju') },
    { shape: 'bottle', title: t('Grind', 'Szlifowanie'), body: t('Ground thin behind the edge on the belt, finished on water stones, then fitted with a handle of oak, ash or walnut and oiled before it leaves.', 'Cienko zeszlifowane za krawędzią na szlifierce taśmowej, wykończone na kamieniach wodnych, potem osadzone w rękojeści z dębu, jesionu lub orzecha i naoliwione przed wysyłką.'), caption: t('The last pass on the stone', 'Ostatnie przejście po kamieniu') },
  ],
  people: [
    { name: 'Tomasz Wilk', role: t('Smith, co-founder', 'Kowal, współzałożyciel'), bio: t('Ten years shoeing horses before the first knife. Does the heavy forging and anything with a long handle.', 'Dziesięć lat podkuwania koni przed pierwszym nożem. Odpowiada za ciężkie kucie i wszystko, co ma długie stylisko.') },
    { name: 'Agnieszka Mróz', role: t('Toolmaker, co-founder', 'Narzędziowiec, współzałożycielka'), bio: t('Heat treatment, grinding and the final edge. Keeps a notebook on every batch and reads it back before the next one.', 'Obróbka cieplna, szlifowanie i ostateczna krawędź. Prowadzi zeszyt każdej partii i czyta go przed następną.') },
    { name: 'Kuba Sowa', role: t('Handles and finishing', 'Rękojeści i wykończenie'), bio: t('Turns the handles from wood dried in the barn loft and fits every one by hand.', 'Toczy rękojeści z drewna suszonego na stryszku stodoły i dopasowuje każdą ręcznie.') },
    { name: 'Ewa Lis', role: t('Orders and sharpening', 'Zamówienia i ostrzenie'), bio: t('Answers every message, packs every parcel and runs the sharpening service on Thursdays.', 'Odpowiada na każdą wiadomość, pakuje każdą paczkę i w czwartki prowadzi usługę ostrzenia.') },
  ],
  stats: [
    { value: t('≈ 120', '≈ 120'), label: t('pieces a month', 'sztuk miesięcznie') },
    { value: t('12', '12'), label: t('years at the anvil', 'lat przy kowadle') },
    { value: t('4', '4'), label: t('people in the forge', 'osoby w kuźni') },
    { value: t('41%', '41%'), label: t('of orders from returning customers', 'zamówień od stałych klientów') },
  ],
  platform: {
    title: t('This is a demo shop built on Swarog', 'To sklep demonstracyjny zbudowany na Swarogu'),
    body: t(
      'KOVAN is invented. Nothing here is for sale, no card is ever charged and no parcel is ever sent. The shop exists to show what the Swarog platform does behind a real storefront.',
      'KOVAN jest zmyślony. Nic tutaj nie jest na sprzedaż, żadna karta nie zostanie obciążona i żadna paczka nie wyjedzie. Sklep istnieje po to, by pokazać, co platforma Swarog robi za prawdziwą witryną.',
    ),
    points: [
      t('Catalogue, prices and live stock come from the ERP (Odoo); "3 left" is a real number from the warehouse.', 'Katalog, ceny i bieżące stany pochodzą z ERP (Odoo); „zostały 3” to prawdziwa liczba z magazynu.'),
      t('Starting checkout reserves the items for 35 minutes, so nobody else can buy the last one from under you.', 'Rozpoczęcie zamówienia rezerwuje towar na 35 minut, więc nikt inny nie kupi ostatniej sztuki w tym czasie.'),
      t('Payments go through Stripe; an order counts as paid only when Stripe confirms it in the background.', 'Płatności idą przez Stripe; zamówienie jest opłacone dopiero wtedy, gdy Stripe potwierdzi to w tle.'),
      t('Every step emits an event that other systems can react to: invoices, shipping, stock alerts, an AI agent.', 'Każdy krok wysyła zdarzenie, na które mogą reagować inne systemy: faktury, wysyłka, alerty stanów, agent AI.'),
    ],
    hoodHint: t(
      'Turn on "Under the hood" to see each event as it happens while you browse, add to cart and pay.',
      'Włącz „Pod maską”, żeby widzieć każde zdarzenie na bieżąco podczas przeglądania, dodawania do koszyka i płacenia.',
    ),
  },
};

export const guides: CareGuideDoc[] = [
  {
    id: 'carbon-steel-knives',
    shape: 'knife',
    minutes: 4,
    applies_to: ['knives'],
    title: t('Caring for a carbon-steel knife', 'Pielęgnacja noża ze stali węglowej'),
    lead: t('Wash, dry, oil now and then. A knife that is looked after for a minute a day keeps its edge for months and outlives its owner.', 'Umyć, wytrzeć, od czasu do czasu naoliwić. Nóż, któremu poświęca się minutę dziennie, trzyma ostrość miesiącami i przeżyje swojego właściciela.'),
    steps: [
      { title: t('Wipe while you work', 'Wycieraj w trakcie pracy'), body: t('Acidic food (tomato, citrus, onion) starts a patina within minutes. Keep a damp cloth on the board and wipe the blade between ingredients.', 'Kwaśne produkty (pomidor, cytrusy, cebula) zaczynają tworzyć patynę w kilka minut. Trzymaj wilgotną ściereczkę przy desce i przecieraj ostrze między składnikami.') },
      { title: t('Wash by hand, straight away', 'Myj ręcznie, od razu'), body: t('Warm water and a drop of washing-up liquid, soft side of the sponge, edge facing away from your hand. Never the dishwasher, never a soak in the sink.', 'Ciepła woda i kropla płynu, miękka strona gąbki, krawędź skierowana od dłoni. Nigdy zmywarka, nigdy moczenie w zlewie.') },
      { title: t('Dry completely', 'Wytrzyj do sucha'), body: t('Dry the blade and the join with the handle with a towel. Water left in the join is where rust starts.', 'Osusz ręcznikiem ostrze i miejsce łączenia z rękojeścią. To woda zostawiona w łączeniu zaczyna rdzę.') },
      { title: t('Oil before storing', 'Naoliw przed odłożeniem'), body: t('If the knife will rest for more than a day or two, put two drops of care oil on a cloth and wipe a thin film over the steel.', 'Jeśli nóż poleży dłużej niż dzień czy dwa, nanieś dwie krople oleju na ściereczkę i rozprowadź cienką warstwę po stali.') },
      { title: t('Hone, then sharpen', 'Najpierw wyrównaj, potem ostrz'), body: t('A few strokes on a ceramic rod each week keep the edge straight. When that stops helping, a 1000-grit stone brings it back in ten minutes, or send it to us.', 'Kilka pociągnięć po ceramicznym pręcie co tydzień utrzymuje krawędź prostą. Gdy to przestaje pomagać, kamień 1000 przywraca ostrość w dziesięć minut; można też przysłać nóż do nas.') },
    ],
    dos: [
      t('Cut on wood or soft plastic boards.', 'Krój na desce z drewna lub miękkiego tworzywa.'),
      t('Store on a magnetic strip, in a block or in a sheath.', 'Przechowuj na listwie magnetycznej, w bloku albo w pochwie.'),
      t('Let a grey-blue patina form: it protects the steel.', 'Pozwól powstać szaroniebieskiej patynie: chroni stal.'),
    ],
    donts: [
      t('Glass, stone or ceramic boards: they roll the edge.', 'Deski ze szkła, kamienia czy ceramiki: zawijają krawędź.'),
      t('Twisting the blade to pry or scrape food off the board.', 'Podważanie ostrzem i zgarnianie nim jedzenia z deski.'),
      t('Leaving it wet, even for an hour.', 'Zostawianie mokrego noża, nawet na godzinę.'),
    ],
    faq: [
      { id: 'spots', question: t('There are orange spots on the blade. Is it ruined?', 'Na ostrzu są pomarańczowe plamki. Czy nóż jest zniszczony?'), answer: t('No. Surface rust comes off with a wine cork and a little oil, or a fine abrasive pad. Rub along the blade, wipe, oil. Dark patina is fine and should stay.', 'Nie. Nalot rdzy schodzi korkiem od wina z odrobiną oleju albo drobną włókniną ścierną. Przecieraj wzdłuż ostrza, wytrzyj, naoliw. Ciemna patyna jest w porządku i powinna zostać.') },
      { id: 'smell', question: t('Food tastes metallic after cutting.', 'Jedzenie po krojeniu ma metaliczny posmak.'), answer: t('That happens with a brand-new blade and acidic food. It disappears once a patina forms, usually within two weeks of daily use.', 'Tak bywa przy nowym ostrzu i kwaśnych produktach. Mija, gdy powstanie patyna, zwykle po dwóch tygodniach codziennego używania.') },
      { id: 'how-often', question: t('How often does it need sharpening?', 'Jak często trzeba ostrzyć?'), answer: t('With weekly honing, a home cook sharpens two or three times a year.', 'Przy cotygodniowym wyrównywaniu krawędzi domowa kuchnia potrzebuje ostrzenia dwa, trzy razy w roku.') },
    ],
    related: ['care-oil', 'sharpening', 'chef-210'],
  },
  {
    id: 'seasoning-pan',
    shape: 'pan',
    minutes: 6,
    applies_to: ['pans'],
    title: t('Seasoning and keeping a carbon-steel pan', 'Sezonowanie i utrzymanie patelni ze stali węglowej'),
    lead: t('Seasoning is a few thin layers of oil baked into the steel. Do it once properly, then cooking does the rest: every steak makes the pan a little more non-stick.', 'Sezonowanie to kilka cienkich warstw oleju wypalonych w stali. Raz zrobione porządnie, dalej dzieje się samo: każdy stek sprawia, że patelnia jest odrobinę bardziej nieprzywierająca.'),
    steps: [
      { title: t('Remove the shipping wax', 'Usuń wosk transportowy'), body: t('Scrub the new pan with hot water and washing-up liquid until the surface no longer feels tacky. Dry it on the hob over low heat.', 'Wyszoruj nową patelnię gorącą wodą z płynem, aż powierzchnia przestanie się kleić. Osusz ją na palniku na małym ogniu.') },
      { title: t('Oil very thinly', 'Bardzo cienko naoliw'), body: t('Rub in half a teaspoon of rapeseed or sunflower oil with a paper towel, inside and out, then wipe it off as if you had made a mistake. What stays is enough.', 'Wetrzyj papierowym ręcznikiem pół łyżeczki oleju rzepakowego lub słonecznikowego, w środku i na zewnątrz, a potem zetrzyj, jakby to była pomyłka. To, co zostanie, wystarczy.') },
      { title: t('Heat until it smokes and stops', 'Grzej, aż zacznie dymić i przestanie'), body: t('Over medium-high heat the oil smokes, then the smoke fades. The pan turns bronze, then brown. Let it cool a little and repeat three or four times.', 'Na średnio-wysokim ogniu olej zacznie dymić, a potem dym zniknie. Patelnia zrobi się brązowa, potem ciemniejsza. Odczekaj chwilę i powtórz trzy, cztery razy.') },
      { title: t('Cook something fatty first', 'Na początek usmaż coś tłustego'), body: t('Fried potatoes, bacon, onions in plenty of oil. Leave eggs and fish for the second week.', 'Smażone ziemniaki, boczek, cebula na sporej ilości tłuszczu. Jajka i ryby zostaw na drugi tydzień.') },
      { title: t('Clean warm, dry hot', 'Czyść na ciepło, susz na gorąco'), body: t('Rinse with hot water and a brush, without soap if you can. Dry on the hob for a minute and wipe in a drop of oil.', 'Spłucz gorącą wodą i szczotką, najlepiej bez płynu. Osusz na palniku przez minutę i wetrzyj kroplę oleju.') },
    ],
    dos: [
      t('Preheat the pan before adding fat.', 'Rozgrzej patelnię przed dodaniem tłuszczu.'),
      t('Use it often: the seasoning likes work.', 'Używaj jej często: sezonowanie lubi pracę.'),
      t('Expect uneven colour at first; it evens out.', 'Spodziewaj się z początku nierównego koloru; wyrówna się.'),
    ],
    donts: [
      t('Long simmering of tomato sauce or wine.', 'Długie duszenie sosu pomidorowego czy wina.'),
      t('The dishwasher or an overnight soak.', 'Zmywarka albo moczenie przez noc.'),
      t('Thick coats of oil: they turn sticky, not slick.', 'Grube warstwy oleju: robią się lepkie, nie gładkie.'),
    ],
    faq: [
      { id: 'flaking', question: t('Black flakes are coming off.', 'Odchodzą czarne płatki.'), answer: t('A layer of seasoning was too thick. Scrub the loose part away with salt and oil, then season that spot again with one thin layer.', 'Któraś warstwa była za gruba. Zetrzyj luźne miejsce solą z olejem i przesezonuj je jeszcze raz jedną cienką warstwą.') },
      { id: 'induction', question: t('Does it work on induction?', 'Czy działa na indukcji?'), answer: t('Yes. Heat it gradually on a medium setting; carbon steel reacts fast and can warp if it goes from cold to full power.', 'Tak. Rozgrzewaj stopniowo na średniej mocy; stal węglowa reaguje szybko i może się odkształcić, jeśli z zimnej od razu dostanie pełną moc.') },
      { id: 'restart', question: t('Can a neglected pan be saved?', 'Czy zaniedbaną patelnię da się uratować?'), answer: t('Almost always. Scour it back to bare steel and season again from the first step. It takes an evening.', 'Prawie zawsze. Wyszoruj do gołej stali i przesezonuj od pierwszego kroku. To zajmuje jeden wieczór.') },
    ],
    related: ['care-oil', 'pan-carbon', 'pan-crepe'],
  },
  {
    id: 'axes-outdoor-iron',
    shape: 'axe',
    minutes: 5,
    applies_to: ['fire', 'home'],
    title: t('Axes and iron that lives outdoors', 'Siekiery i żelazo, które mieszka na dworze'),
    lead: t('An axe, a poker or a hook rail by the door meets rain, frost and ash. A little wax and a dry place are all they ask for.', 'Siekiera, pogrzebacz czy listwa z hakami przy drzwiach spotykają deszcz, mróz i popiół. Proszą tylko o odrobinę wosku i suche miejsce.'),
    steps: [
      { title: t('Brush off ash and sap', 'Zmieć popiół i żywicę'), body: t('Ash draws moisture and sap hardens on the steel. A stiff brush after use, and a cloth with a little oil for sap.', 'Popiół przyciąga wilgoć, a żywica twardnieje na stali. Sztywna szczotka po użyciu, a na żywicę ściereczka z odrobiną oleju.') },
      { title: t('Keep the edge covered', 'Trzymaj ostrze w pokrowcu'), body: t('The leather sheath protects the edge and your hands. Take it off when the head is wet and let both dry separately.', 'Skórzany pokrowiec chroni ostrze i dłonie. Zdejmij go, gdy głowica jest mokra, i susz oba osobno.') },
      { title: t('Wax the iron twice a year', 'Woskuj żelazo dwa razy w roku'), body: t('Warm the piece slightly, rub in a thin coat of beeswax or care oil and buff it. Spring and autumn are a good rhythm.', 'Lekko ogrzej przedmiot, wetrzyj cienką warstwę wosku pszczelego lub oleju i wypoleruj. Wiosna i jesień to dobry rytm.') },
      { title: t('Check the head', 'Sprawdź osadzenie głowicy'), body: t('Before splitting, look at the wedge and the eye. A loose head is dangerous: stop and bring it to us or to a local smith.', 'Przed rąbaniem obejrzyj klin i oko. Luźna głowica jest niebezpieczna: przerwij pracę i przynieś ją do nas albo do kowala w okolicy.') },
    ],
    dos: [
      t('Hang tools under a roof, off the ground.', 'Wieszaj narzędzia pod dachem, nad ziemią.'),
      t('Touch up the axe edge with a puck stone.', 'Poprawiaj ostrze siekiery okrągłą osełką.'),
      t('Split on a chopping block, not the ground.', 'Rąb na pieńku, nie na ziemi.'),
    ],
    donts: [
      t('Leaving the axe in the block over winter.', 'Zostawianie siekiery wbitej w pieniek na zimę.'),
      t('Using the poll as a hammer on steel wedges.', 'Używanie obucha jako młotka do stalowych klinów.'),
      t('Drying a wet handle next to the stove.', 'Suszenie mokrego styliska przy piecu.'),
    ],
    faq: [
      { id: 'rust-outdoor', question: t('The hook rail by the door has rusted.', 'Listwa z hakami przy drzwiach zardzewiała.'), answer: t('Rub it with steel wool, wipe the dust off and wax it warm. A rust-brown tone under the wax is normal for outdoor iron.', 'Przetrzyj wełną stalową, zetrzyj pył i zawoskuj na ciepło. Rdzawy odcień pod woskiem to normalne dla żelaza na dworze.') },
      { id: 'grinder', question: t('Can I sharpen the axe on a bench grinder?', 'Czy mogę naostrzyć siekierę na szlifierce stołowej?'), answer: t('Better not: it heats the edge and ruins the temper in seconds. A file and a puck stone are slower and safe.', 'Lepiej nie: przegrzewa krawędź i w kilka sekund niszczy hartowanie. Pilnik i osełka są wolniejsze, ale bezpieczne.') },
    ],
    related: ['care-oil', 'axe-splitting', 'hatchet'],
  },
  {
    id: 'wooden-handles',
    shape: 'bottle',
    minutes: 3,
    applies_to: ['knives', 'fire', 'home'],
    title: t('Wooden handles', 'Drewniane rękojeści'),
    lead: t('Oak, ash and walnut handles are oiled, not varnished, so they stay warm in the hand and do not get slippery. They need oil about once a month.', 'Rękojeści z dębu, jesionu i orzecha są olejowane, nie lakierowane, więc pozostają ciepłe w dłoni i nie robią się śliskie. Potrzebują oleju mniej więcej raz w miesiącu.'),
    steps: [
      { title: t('Notice when it looks pale', 'Zauważ, kiedy jest jaśniejsza'), body: t('Dry wood looks lighter and feels rough. That is the moment, not a calendar date.', 'Suche drewno jest jaśniejsze i szorstkie w dotyku. To jest właściwy moment, nie data w kalendarzu.') },
      { title: t('Oil and wait', 'Naoliw i odczekaj'), body: t('Rub in a few drops of care oil, leave it for twenty minutes and wipe off what the wood has not taken.', 'Wetrzyj kilka kropli oleju, odczekaj dwadzieścia minut i zetrzyj to, czego drewno nie wchłonęło.') },
      { title: t('Smooth raised grain', 'Wygładź podniesione włókna'), body: t('If the surface feels fuzzy after washing, a light pass with 400-grit paper and another drop of oil makes it smooth again.', 'Jeśli po myciu powierzchnia jest włochata, lekkie przetarcie papierem 400 i kolejna kropla oleju znów ją wygładzą.') },
    ],
    dos: [
      t('Dry the handle as carefully as the blade.', 'Wycieraj rękojeść równie starannie jak ostrze.'),
      t('Use a food-safe oil only.', 'Używaj tylko oleju spożywczego.'),
    ],
    donts: [
      t('Olive oil: it goes rancid in the wood.', 'Oliwa z oliwek: jełczeje w drewnie.'),
      t('Varnish or lacquer: it cracks and traps water.', 'Lakier: pęka i zatrzymuje wodę.'),
    ],
    faq: [
      { id: 'crack', question: t('A hairline crack has appeared.', 'Pojawiło się włoskowate pęknięcie.'), answer: t('Oil it generously and keep it away from heat for a week. If it grows, send it to us and we will rehandle it.', 'Naoliw obficie i przez tydzień trzymaj z dala od ciepła. Jeśli się powiększy, przyślij do nas, a wymienimy rękojeść.') },
      { id: 'colour', question: t('The handle has darkened.', 'Rękojeść ściemniała.'), answer: t('That is the oil curing and the wood ageing. It is expected and it is part of the character.', 'To olej utwardza się w drewnie, a drewno dojrzewa. Tak ma być i to część jego charakteru.') },
    ],
    related: ['care-oil', 'santoku-165', 'hook-rail'],
  },
];
