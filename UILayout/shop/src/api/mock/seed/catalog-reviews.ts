import type { Review, ReviewTheme } from '../../contract/catalog';

export const REVIEW_BASE = Date.UTC(2026, 11, 14, 10, 0, 0);
const DAY = 86_400_000;

interface Extra {
  photos?: number;
  helpful?: number;
  reply?: [string, string];
  verified?: boolean;
}

type Raw = [author: string, rating: number, daysAgo: number, themes: ReviewTheme[], en: string, pl: string, extra?: Extra];

const raw: Record<string, Raw[]> = {
  'chef-210': [
    ['Marta K.', 5, 12, ['edge', 'weight'], 'Holds an edge for weeks of daily onions and herbs. The balance sits right at the pinch, so long prep does not tire the wrist.', 'Trzyma ostrość przez tygodnie codziennej cebuli i ziół. Wyważenie jest dokładnie w chwycie, więc długie krojenie nie męczy nadgarstka.', { photos: 2, helpful: 41 }],
    ['Tomasz W.', 5, 47, ['delivery', 'engraving'], 'Arrived oiled, wrapped in waxed paper, with a handwritten note. The engraved initials on the spine are clean and deep.', 'Przyszedł naoliwiony, w woskowanym papierze, z odręczną notką. Grawerowane inicjały na grzbiecie są czyste i głębokie.', { photos: 1, helpful: 18 }],
    ['Anna B.', 4, 96, ['patina', 'care'], 'It turns grey-blue within a week, exactly as the care card warns. Wiping it after every use took me a while to get used to.', 'Po tygodniu robi się szaroniebieski, dokładnie tak, jak uprzedza karta pielęgnacji. Do wycierania po każdym użyciu musiałam się przyzwyczaić.', { helpful: 22 }],
    ['Piotr Z.', 5, 181, ['edge', 'value'], 'Cheaper knives went back in the drawer. Three months in and I have only stropped it twice.', 'Tańsze noże wróciły do szuflady. Po trzech miesiącach przeciągnąłem go na pasku tylko dwa razy.', { helpful: 9 }],
    ['Ewa M.', 3, 264, ['patina', 'care'], 'Left it wet overnight once and found orange spots in the morning. My mistake, but I wish it forgave a little more.', 'Raz zostawiłam go mokrego na noc i rano były rdzawe plamki. Mój błąd, ale wolałabym, żeby wybaczał trochę więcej.', { helpful: 31, reply: ['Those spots come off with care oil and a cork, or send it to us and we will clean it at no cost. Carbon steel cannot be made forgiving without losing the edge.', 'Takie plamki zejdą olejem i korkiem. Można też odesłać nóż do nas, wyczyścimy go bezpłatnie. Stali węglowej nie da się uczynić bardziej wyrozumiałą bez utraty ostrości.'] }],
    ['Kasia L.', 5, 352, ['weight', 'finish'], 'The forge-scale finish looks even better in person. Light enough for fine work, heavy enough for squash.', 'Wykończenie ze zgorzeliną na żywo wygląda jeszcze lepiej. Dość lekki do precyzji, dość ciężki na dynię.', { photos: 3, helpful: 14 }],
  ],
  'santoku-165': [
    ['Agnieszka P.', 5, 8, ['edge'], 'Paper-thin slices of cucumber with no effort. The flat profile suits my push cut.', 'Ogórek w plastrach cienkich jak papier, bez wysiłku. Płaski profil pasuje do mojego cięcia od siebie.', { photos: 1, helpful: 12 }],
    ['Jakub R.', 5, 63, ['weight', 'value'], 'Lighter than the chef knife and quicker on a small board. Worth every złoty.', 'Lżejszy od noża szefa i szybszy na małej desce. Wart każdej złotówki.', { helpful: 6 }],
    ['Monika S.', 4, 140, ['patina', 'care'], 'A patina came in after a week of tomatoes. Looks lovely now, but the first days I worried.', 'Po tygodniu pomidorów pojawiła się patyna. Teraz wygląda pięknie, ale pierwsze dni się martwiłam.', { helpful: 17 }],
    ['Bartek N.', 5, 233, ['delivery'], 'Packed in a wooden sleeve inside a sturdy box. Courier left it at a parcel locker, nothing moved.', 'Zapakowany w drewnianą osłonę w solidnym pudełku. Kurier zostawił go w paczkomacie, nic się nie przesunęło.', { helpful: 4 }],
    ['Iwona T.', 5, 391, ['edge', 'engraving'], 'Engraved for my sister. Still sharp a year later, she says.', 'Grawerowany dla siostry. Po roku nadal ostry, jak mówi.', { helpful: 3 }],
  ],
  'paring-90': [
    ['Zofia G.', 5, 21, ['weight', 'edge'], 'Sits in the hand like a pen. Peels apples in one ribbon.', 'Leży w dłoni jak pióro. Obiera jabłka jedną wstążką.', { helpful: 15 }],
    ['Michał D.', 4, 77, ['care'], 'Very sharp, but such a small blade dries so fast that I forget to oil it. No rust yet.', 'Bardzo ostry, ale tak małe ostrze tak szybko schnie, że zapominam go naoliwić. Rdzy na razie brak.', { helpful: 5 }],
    ['Ola W.', 5, 158, ['value', 'delivery'], 'A perfect small gift. It came in two days with a care card in Polish.', 'Idealny mały prezent. Dotarł w dwa dni z kartą pielęgnacji po polsku.', { photos: 1, helpful: 7 }],
    ['Krzysztof B.', 4, 300, ['edge'], 'Edge is great, though the tip is thin and I chipped it on a peach stone.', 'Ostrze świetne, choć czubek jest cienki i wyszczerbiłem go na pestce brzoskwini.', { helpful: 11, reply: ['A thin tip is the price of a good paring edge. Send it in and we will regrind it for free within the first year.', 'Cienki czubek to cena dobrego ostrza do obierania. Odeślij go do nas, w pierwszym roku przeszlifujemy go bezpłatnie.'] }],
  ],
  'bread-240': [
    ['Natalia J.', 5, 15, ['edge'], 'Goes through a dark rye crust without tearing the crumb.', 'Przechodzi przez skórkę ciemnego żytniego, nie rwąc miąższu.', { photos: 2, helpful: 19 }],
    ['Paweł K.', 4, 88, ['weight'], 'Long and well balanced. A touch heavy for soft rolls.', 'Długi i dobrze wyważony. Do miękkich bułek odrobinę za ciężki.', { helpful: 6 }],
    ['Dorota M.', 5, 172, ['value'], 'Bought it in the sale. My old serrated knife went to the garage.', 'Kupiony na wyprzedaży. Mój stary ząbkowany nóż wylądował w garażu.', { helpful: 3 }],
    ['Robert C.', 3, 245, ['delivery'], 'The knife is fine, but the parcel took a week because the courier lost it for a few days.', 'Nóż jest w porządku, ale paczka szła tydzień, bo kurier zgubił ją na kilka dni.', { helpful: 8, reply: ['We are sorry about the wait. We now ship knives with tracking only, and that courier is no longer on our list.', 'Przepraszamy za czekanie. Noże wysyłamy teraz wyłącznie z numerem śledzenia, a tego kuriera nie ma już na naszej liście.'] }],
    ['Hanna Z.', 5, 410, ['edge', 'care'], 'Teeth still bite after a year. A drop of oil on Sundays is all it gets.', 'Po roku zęby wciąż gryzą. Dostaje tylko kroplę oleju w niedzielę.', { helpful: 5 }],
  ],
  'cleaver-180': [
    ['Grzegorz S.', 5, 30, ['weight'], 'The weight does the work. Through chicken joints in one stroke.', 'Ciężar robi swoje. Przez stawy kurczaka jednym ruchem.', { photos: 1, helpful: 13 }],
    ['Lena F.', 5, 120, ['edge', 'finish'], 'Thick spine, keen edge. The oak handle has a nice grip even with wet hands.', 'Gruby grzbiet, ostra krawędź. Dębowa rękojeść dobrze trzyma się nawet mokrej dłoni.', { helpful: 4 }],
    ['Adam P.', 4, 205, ['weight', 'care'], 'Too heavy for my partner, perfect for me. Needs drying straight away like all their steel.', 'Dla mojej partnerki za ciężki, dla mnie idealny. Jak cała ich stal wymaga natychmiastowego wycierania.', { helpful: 7 }],
    ['Weronika H.', 5, 330, ['engraving'], 'Engraved with the name of our restaurant. Looks proud on the rail.', 'Grawer z nazwą naszej restauracji. Dumnie wygląda na listwie.', { photos: 2, helpful: 2 }],
  ],
  'pan-carbon': [
    ['Łukasz O.', 5, 6, ['patina', 'care'], 'Seasoned it twice as the card says and eggs slide off after a week. It gets better every time.', 'Wypaliłem ją dwa razy według karty i po tygodniu jajka same zjeżdżają. Z każdym razem jest lepiej.', { photos: 3, helpful: 37 }],
    ['Beata R.', 5, 54, ['weight'], 'Sears like my grandmother\u2019s cast iron at half the weight. I can toss with one hand.', 'Smaży jak żeliwo mojej babci przy połowie wagi. Mogę podrzucać jedną ręką.', { helpful: 16 }],
    ['Kamil W.', 4, 110, ['care'], 'Works well on induction. The first weeks of no soap and drying on the hob need discipline.', 'Dobrze działa na indukcji. Pierwsze tygodnie bez detergentu i suszenia na płycie wymagają dyscypliny.', { helpful: 21 }],
    ['Joanna L.', 2, 198, ['patina', 'care'], 'Tomato sauce stripped the seasoning and it went patchy and grey. I expected less fuss.', 'Sos pomidorowy zdarł wypalenie i patelnia zrobiła się szara w łaty. Spodziewałam się mniej zachodu.', { helpful: 28, reply: ['Acid lifts young seasoning. Re-season once, keep sauces for later, and the patchy look evens out within a few fries. We are happy to talk you through it by phone.', 'Kwas zdejmuje młode wypalenie. Wystarczy wypalić ją raz jeszcze i na razie nie gotować na niej sosów, po kilku smażeniach łaty się wyrównają. Chętnie przeprowadzimy przez to telefonicznie.'] }],
    ['Mateusz G.', 5, 287, ['delivery', 'value'], 'The 28 came double-boxed with a tin of seasoning wax. Will outlive me.', 'Wersja 28 cm przyszła w podwójnym kartonie z puszką wosku do wypalania. Przeżyje mnie.', { helpful: 9 }],
    ['Sylwia N.', 5, 405, ['weight', 'patina'], 'Almost black now, a year on. Steaks crust in two minutes.', 'Po roku prawie czarna. Stek łapie skórkę w dwie minuty.', { photos: 1, helpful: 12 }],
  ],
  'pan-crepe': [
    ['Alicja B.', 5, 18, ['weight'], 'The low rim makes flipping easy. First crêpe no longer goes to the dog.', 'Niski rant ułatwia przewracanie. Pierwszy naleśnik już nie idzie dla psa.', { helpful: 14 }],
    ['Damian K.', 4, 91, ['care', 'patina'], 'Took three sessions to season evenly. Now it is the most used pan we own.', 'Równe wypalenie zajęło trzy podejścia. Teraz to nasza najczęściej używana patelnia.', { helpful: 8 }],
    ['Renata S.', 5, 176, ['value'], 'A real pan for under 300 zł. Thin enough to heat fast, thick enough not to warp.', 'Prawdziwa patelnia za mniej niż 300 zł. Dość cienka, żeby szybko się nagrzać, dość gruba, żeby się nie wypaczyć.', { helpful: 5 }],
    ['Filip M.', 3, 260, ['delivery'], 'Arrived with a dent in the rim. Replacement came fast and was perfect.', 'Dotarła z wgnieceniem na rancie. Wymiana przyszła szybko i była idealna.', { helpful: 10, reply: ['Thank you for the photos. We changed the box for pans after this and add corner guards now.', 'Dziękujemy za zdjęcia. Po tej sytuacji zmieniliśmy karton na patelnie i dodajemy teraz narożniki ochronne.'] }],
    ['Maria W.', 5, 380, ['patina'], 'Dark and glossy after a winter of Sunday crêpes.', 'Ciemna i błyszcząca po zimie niedzielnych naleśników.', { photos: 1, helpful: 4 }],
  ],
  'pan-fire': [
    ['Szymon T.', 5, 40, ['weight'], 'The long handle keeps my hands out of the heat. Eggs and bacon on the coals at the lake.', 'Długa rączka trzyma dłonie z dala od żaru. Jajka i boczek na węglach nad jeziorem.', { photos: 3, helpful: 11 }],
    ['Karolina J.', 5, 133, ['patina', 'care'], 'Soot and fire gave it the best patina. A wipe with oil at home and it is ready again.', 'Sadza i ogień dały jej najlepszą patynę. W domu przetarcie olejem i znów gotowa.', { helpful: 6 }],
    ['Wojciech P.', 4, 221, ['weight'], 'Heavy to carry on a long hike, ideal for the campsite.', 'Ciężka do noszenia na długim szlaku, idealna na biwak.', { helpful: 5 }],
    ['Emilia R.', 5, 345, ['delivery'], 'Came wrapped in jute with a leather loop for hanging.', 'Przyszła owinięta jutą, z rzemieniem do zawieszenia.', { helpful: 2 }],
  ],
  'axe-splitting': [
    ['Marek Z.', 5, 26, ['weight', 'edge'], 'Opens oak rounds in one swing. The head mass is right where it should be.', 'Otwiera dębowe kłody jednym zamachem. Masa głowicy jest dokładnie tam, gdzie powinna.', { photos: 2, helpful: 24 }],
    ['Jan K.', 5, 104, ['delivery'], 'The leather sheath is thick and well stitched. Boxed like a gift.', 'Skórzany pokrowiec jest gruby i porządnie przeszyty. Zapakowana jak prezent.', { helpful: 7 }],
    ['Tadeusz W.', 5, 190, ['finish', 'engraving'], 'Had the date of our house engraved on the cheek. Lovely deep strokes.', 'Na policzku głowicy wygrawerowaliśmy datę budowy domu. Piękne, głębokie kreski.', { photos: 1, helpful: 5 }],
    ['Bogdan L.', 4, 302, ['care'], 'The head rusts a little in the woodshed. Oil twice a winter fixes it.', 'W drewutni głowica trochę rdzewieje. Olej dwa razy na zimę załatwia sprawę.', { helpful: 9 }],
    ['Irena S.', 5, 400, ['weight', 'value'], 'Lighter on the shoulders than my old maul and splits more.', 'Lżejsza dla ramion niż mój stary młot, a rozłupuje więcej.', { helpful: 3 }],
  ],
  hatchet: [
    ['Krystian M.', 5, 33, ['edge'], 'Shaves feather sticks out of the box.', 'Prosto z pudełka strugam nim wiórki na rozpałkę.', { photos: 1, helpful: 10 }],
    ['Patrycja O.', 5, 117, ['weight'], 'Light on the pack, and the short handle chokes up nicely for carving.', 'Lekki w plecaku, a krótkie stylisko wygodnie się skraca przy struganiu.', { helpful: 6 }],
    ['Dominik B.', 4, 211, ['care'], 'Edge stays keen, but the head picks up rust on wet trips. A rag with oil sorts it.', 'Ostrze trzyma, ale na mokrych wyjazdach głowica łapie rdzę. Szmatka z olejem to załatwia.', { helpful: 8 }],
    ['Rafał G.', 5, 299, ['engraving', 'delivery'], 'A gift for my brother, engraved with his initials. Arrived the day before his birthday.', 'Prezent dla brata, z grawerem jego inicjałów. Dotarł dzień przed urodzinami.', { helpful: 2 }],
    ['Julia C.', 5, 395, ['finish'], 'The ash handle is smooth and the oil finish feels warm.', 'Jesionowe stylisko jest gładkie, a olejowane wykończenie przyjemnie ciepłe.', { helpful: 3 }],
  ],
  'fire-poker': [
    ['Stefan W.', 5, 45, ['finish'], 'The twist in the bar catches the firelight. Feels like a family heirloom.', 'Skręt pręta łapie światło ognia. Jak pamiątka rodzinna.', { photos: 2, helpful: 8 }],
    ['Elżbieta K.', 4, 150, ['weight'], 'Good length for our stove, a bit light for moving big logs.', 'Dobra długość do naszego pieca, trochę lekki do przesuwania dużych polan.', { helpful: 4 }],
    ['Henryk P.', 5, 260, ['value', 'delivery'], 'Simple, well made, fairly priced. Came with a hook for the wall.', 'Prosty, dobrze zrobiony, w uczciwej cenie. Przyszedł z hakiem do ściany.', { helpful: 2 }],
    ['Magda T.', 5, 370, ['care'], 'Waxed finish has not marked our hearth once.', 'Woskowane wykończenie ani razu nie pobrudziło nam paleniska.', { helpful: 1 }],
  ],
  'fire-tongs': [
    ['Leszek R.', 5, 60, ['weight'], 'Grip a burning log with one hand and set it exactly where I want.', 'Chwytam płonące polano jedną ręką i kładę je dokładnie tam, gdzie chcę.', { helpful: 5 }],
    ['Gabriela M.', 4, 165, ['delivery'], 'Shipped separately from the partner smithy and came two days after the rest of my order.', 'Wysłane osobno z kuźni partnerskiej, dotarły dwa dni po reszcie zamówienia.', { helpful: 9 }],
    ['Artur N.', 4, 280, ['finish'], 'Solid, though the finish is plainer than KOVAN\u2019s own pieces.', 'Solidne, choć wykończenie skromniejsze niż w wyrobach samego KOVAN.', { helpful: 6, reply: ['That is fair. These come from a partner smithy we trust; we keep their own finish rather than rework it.', 'To uczciwa uwaga. Szczypce robi zaufana kuźnia partnerska, a my zostawiamy jej własne wykończenie, zamiast je przerabiać.'] }],
    ['Teresa B.', 5, 390, ['value'], 'Sturdy jaws, no wobble at the pivot after a full winter.', 'Mocne szczęki, po całej zimie zero luzu na osi.', { helpful: 2 }],
  ],
  'hook-rail': [
    ['Kinga S.', 5, 20, ['finish'], 'Our pans hang from it in the kitchen. Looks like it came from an old smithy.', 'Wiszą na niej nasze patelnie. Wygląda, jakby pochodziła ze starej kuźni.', { photos: 2, helpful: 9 }],
    ['Marcin W.', 4, 95, ['delivery'], 'Screws included, but none for a hollow wall. Bought anchors myself.', 'Śruby w zestawie, ale żadnych do ścian z płyt. Kołki dokupiłem sam.', { helpful: 12, reply: ['Thanks, we now add a set of plasterboard anchors to every rail.', 'Dzięki, do każdej listwy dokładamy teraz komplet kołków do płyt gipsowych.'] }],
    ['Dagmara L.', 5, 188, ['weight'], 'Holds a 32 cm pan and a skillet without bending.', 'Trzyma patelnię 32 cm i ogniskową bez wyginania.', { helpful: 4 }],
    ['Oskar P.', 5, 310, ['value'], 'The 60 cm one took every coat in our hallway.', 'Sześćdziesiątka pomieściła wszystkie kurtki w naszym przedpokoju.', { helpful: 3 }],
    ['Wiktoria J.', 4, 402, ['care'], 'In a steamy kitchen it needed oil once. Otherwise no care at all.', 'W parującej kuchni raz trzeba było ją naoliwić. Poza tym zero pielęgnacji.', { helpful: 1 }],
  ],
  'candle-holder': [
    ['Ula K.', 5, 9, ['finish'], 'The split bar looks beautiful with a tall taper. We bought four for the table.', 'Rozcięty pręt pięknie wygląda z wysoką świecą. Kupiliśmy cztery na stół.', { photos: 3, helpful: 16 }],
    ['Norbert G.', 5, 99, ['engraving'], 'Engraved with our wedding date. Every guest asked about it.', 'Z grawerem daty naszego ślubu. Pytał o niego każdy gość.', { photos: 1, helpful: 7 }],
    ['Sabina R.', 4, 185, ['finish'], 'The 22 mm holder grips standard tapers, thinner ones wobble a little.', 'Uchwyt 22 mm trzyma zwykłe świece stołowe, cieńsze trochę się kiwają.', { helpful: 5 }],
    ['Igor M.', 5, 290, ['delivery', 'value'], 'Small price for a real forged piece. Packed in a little linen bag.', 'Niewielka cena za prawdziwy kuty przedmiot. Zapakowany w lniany woreczek.', { helpful: 3 }],
    ['Paulina W.', 5, 385, ['care'], 'Wax drips peel right off the steel.', 'Kapiący wosk łatwo schodzi ze stali.', { helpful: 2 }],
  ],
  'care-oil': [
    ['Edyta S.', 5, 4, ['care', 'patina'], 'A few drops after washing and no more spots on my knife. Smells of almost nothing.', 'Kilka kropel po myciu i koniec z plamkami na nożu. Prawie nie pachnie.', { helpful: 20 }],
    ['Konrad L.', 5, 70, ['care'], 'Use it on the knives, the pan and the oak board. The 100 ml lasts months.', 'Używam do noży, patelni i dębowej deski. 100 ml starcza na miesiące.', { helpful: 11 }],
    ['Aneta P.', 4, 155, ['delivery'], 'The dropper cap leaked a little in transit, the bag it came in caught it.', 'Zakraplacz trochę przeciekł w transporcie, ale złapał to woreczek, w którym przyszedł.', { helpful: 6 }],
    ['Przemek D.', 5, 240, ['value'], 'Cheaper than the specialist oil I used before and works the same.', 'Tańszy niż specjalistyczny olej, którego używałem wcześniej, a działa tak samo.', { helpful: 4 }],
    ['Marzena K.', 5, 340, ['patina', 'care'], 'Our axe spent the winter outside the shed with a coat of this and no rust.', 'Nasza siekiera przezimowała pod wiatą pod warstwą tego oleju, bez rdzy.', { helpful: 3 }],
  ],
  sharpening: [
    ['Wiesław B.', 5, 14, ['edge', 'delivery'], 'Sent two old knives, got them back in five days sharper than new.', 'Wysłałem dwa stare noże, po pięciu dniach wróciły ostrzejsze niż nowe.', { helpful: 13 }],
    ['Halina M.', 5, 100, ['edge'], 'They even fixed a chip on the tip of my paring knife.', 'Naprawili nawet wyszczerbiony czubek mojego noża do obierania.', { helpful: 7 }],
    ['Cezary T.', 4, 199, ['delivery'], 'Great edge, but I had to print the shipping label myself.', 'Świetne ostrze, ale etykietę wysyłkową musiałem wydrukować sam.', { helpful: 5, reply: ['You no longer need to: the parcel locker code now comes by email with no label to print.', 'Już nie trzeba: kod do paczkomatu przychodzi teraz mailem i nie ma czego drukować.'] }],
    ['Lidia W.', 5, 320, ['care', 'value'], 'Came back oiled with a short note on how to keep the edge.', 'Wróciły naoliwione, z krótką notką, jak dbać o ostrze.', { helpful: 2 }],
  ],
};

export const reviewsByFamily: Record<string, Review[]> = Object.fromEntries(
  Object.entries(raw).map(([family, list]) => [
    family,
    list.map(([author, rating, daysAgo, themes, en, pl, extra = {}], n): Review => {
      const photos = extra.photos ?? 0;
      return {
        id: `${family}-r${n}`,
        author,
        rating,
        text: { en, pl },
        verified: extra.verified ?? true,
        with_photo: photos > 0,
        date: REVIEW_BASE - daysAgo * DAY,
        themes,
        photos,
        helpful: extra.helpful ?? 0,
        reply: extra.reply ? { en: extra.reply[0], pl: extra.reply[1] } : undefined,
      };
    }),
  ]),
);

const deficitShare = [0.1, 0.1, 0.25, 0.55];

export function ratingBreakdown(rating: number, count: number, sample: Review[]): [number, number, number, number, number] {
  const deficit = Math.max(0, 5 - rating);
  const low = deficitShare.map((share, i) => {
    const stars = i + 1;
    const fromAverage = Math.round((count * deficit * share) / (5 - stars));
    const seen = sample.filter((r) => r.rating === stars).length;
    return Math.max(fromAverage, seen);
  });
  const five = Math.max(0, count - low.reduce((a, b) => a + b, 0));
  return [low[0]!, low[1]!, low[2]!, low[3]!, five];
}
