import type { Question } from '../../contract/catalog';
import { REVIEW_BASE } from './catalog-reviews';

const DAY = 86_400_000;

type Answer = [by: 'forge' | 'buyer', author: string, daysAfter: number, en: string, pl: string];
type Raw = [author: string, daysAgo: number, en: string, pl: string, answer?: Answer];

const FORGE = 'KOVAN';

const raw: Record<string, Raw[]> = {
  'chef-210': [
    ['Kuba M.', 9, 'Can I use it on a glass cutting board?', 'Czy mogę kroić nim na szklanej desce?', ['forge', FORGE, 1, 'Please do not: glass and stone dull any edge in minutes. Use end-grain wood or a soft plastic board.', 'Lepiej nie: szkło i kamień tępią każde ostrze w kilka minut. Najlepsza jest deska z drewna sztorcowego albo z miękkiego tworzywa.']],
    ['Ania R.', 40, 'Is the walnut handle left-hand friendly?', 'Czy orzechowa rękojeść pasuje osobom leworęcznym?', ['forge', FORGE, 1, 'Yes. The handle is symmetric and the edge is ground 50/50, so it cuts the same in either hand.', 'Tak. Rękojeść jest symetryczna, a ostrze szlifowane 50/50, więc tnie tak samo w każdej dłoni.']],
    ['Olek P.', 120, 'How long does the edge last before it needs the stone?', 'Jak długo ostrze trzyma, zanim trzeba sięgnąć po kamień?', ['buyer', 'Marta K.', 3, 'For me about two months of daily cooking, with a strop every couple of weeks.', 'U mnie około dwóch miesięcy codziennego gotowania, z paskiem co dwa tygodnie.']],
  ],
  'santoku-165': [
    ['Ewelina S.', 15, 'Is it good for slicing raw fish?', 'Czy nadaje się do krojenia surowej ryby?', ['forge', FORGE, 2, 'It works, but a longer blade gives a cleaner single stroke. For sashimi the 210 chef knife is the better pick.', 'Da radę, ale dłuższe ostrze daje czystsze cięcie jednym ruchem. Do sashimi lepszy będzie nóż szefa 210.']],
    ['Tomek K.', 70, 'Does it come with a blade guard?', 'Czy w zestawie jest osłona na ostrze?', ['forge', FORGE, 1, 'Yes, a wooden sleeve lined with felt.', 'Tak, drewniana osłona wyłożona filcem.']],
  ],
  'paring-90': [
    ['Basia L.', 25, 'Can I carry it on a picnic?', 'Czy mogę zabrać go na piknik?', ['buyer', 'Ola W.', 4, 'I do, in the sleeve it comes with. Just wipe it dry before it goes back in.', 'Zabieram, w osłonie z zestawu. Tylko wytrzyj go do sucha, zanim go schowasz.']],
    ['Witek G.', 5, 'Will you make a version with a 70 mm blade?', 'Czy zrobicie wersję z ostrzem 70 mm?'],
  ],
  'bread-240': [
    ['Marek D.', 30, 'Can the serration be sharpened?', 'Czy ząbki da się naostrzyć?', ['forge', FORGE, 1, 'Yes, we resharpen serrated blades in our sharpening service, tooth by tooth.', 'Tak, w usłudze ostrzenia ostrzymy także noże ząbkowane, ząbek po ząbku.']],
    ['Kasia N.', 90, 'Is the sale price going to last?', 'Czy cena promocyjna jeszcze potrwa?', ['forge', FORGE, 1, 'Until this batch is gone. The lowest price of the 30 days before the reduction is shown under the price.', 'Do wyczerpania tej partii. Najniższa cena z 30 dni przed obniżką jest podana pod ceną.']],
  ],
  'cleaver-180': [
    ['Robert W.', 12, 'Can it go through beef bones?', 'Czy przetnie kości wołowe?', ['forge', FORGE, 1, 'Joints and poultry bones, yes. For thick marrow bones use a saw: they chip any kitchen steel.', 'Stawy i kości drobiu tak. Do grubych kości szpikowych lepsza piła: wyszczerbią każdą stal kuchenną.']],
    ['Igor S.', 4, 'Is there a heavier version for butchery?', 'Czy jest cięższa wersja do pracy rzeźnickiej?'],
  ],
  'pan-carbon': [
    ['Natalia K.', 6, 'Does it work on induction?', 'Czy działa na indukcji?', ['forge', FORGE, 1, 'Yes, on every hob: gas, induction, electric, the oven and open fire. Heat it up slowly on induction.', 'Tak, na każdej płycie: gaz, indukcja, płyta elektryczna, piekarnik i ogień. Na indukcji nagrzewaj ją powoli.']],
    ['Piotr B.', 35, 'Is it seasoned when it arrives?', 'Czy przychodzi już wypalona?', ['forge', FORGE, 1, 'It arrives with a thin wax coat against rust. You season it once at home, it takes ten minutes.', 'Przychodzi z cienką warstwą wosku przeciw rdzy. Wypalasz ją raz w domu, to zajmuje dziesięć minut.']],
    ['Ala M.', 80, 'Which size for two people?', 'Jaki rozmiar dla dwóch osób?', ['buyer', 'Beata R.', 2, 'We are two and use the 28 for almost everything.', 'Jest nas dwoje i do prawie wszystkiego używamy 28.']],
    ['Grzegorz L.', 2, 'Can I cook tomato sauce in it?', 'Czy mogę gotować na niej sos pomidorowy?'],
  ],
  'pan-crepe': [
    ['Hania J.', 22, 'Is it oven safe?', 'Czy można wkładać ją do piekarnika?', ['forge', FORGE, 1, 'Yes, the whole pan is steel, up to any temperature your oven reaches.', 'Tak, cała patelnia jest ze stali, wytrzyma każdą temperaturę piekarnika.']],
    ['Dawid R.', 100, 'Does it come with a spreader?', 'Czy w zestawie jest rozsmarowywacz do ciasta?', ['forge', FORGE, 1, 'Not yet; a beech spreader is coming in spring.', 'Jeszcze nie; bukowy rozsmarowywacz pojawi się wiosną.']],
  ],
  'pan-fire': [
    ['Kamil T.', 18, 'Can I use it on a gas hob at home?', 'Czy mogę używać jej w domu na gazie?', ['forge', FORGE, 1, 'You can, but the 70 cm handle makes it awkward. It is made for coals and a grill grate.', 'Można, ale 70 cm rączki robi swoje. Powstała z myślą o żarze i ruszcie.']],
    ['Ola B.', 110, 'Does the handle get hot?', 'Czy rączka się nagrzewa?', ['buyer', 'Szymon T.', 5, 'The last 20 cm stay cool enough to hold, the rest gets warm.', 'Ostatnie 20 cm da się trzymać gołą ręką, reszta robi się ciepła.']],
  ],
  'axe-splitting': [
    ['Bogdan K.', 14, 'Is the handle replaceable?', 'Czy stylisko można wymienić?', ['forge', FORGE, 1, 'Yes. Send the head to us and we hang a new handle in your chosen wood.', 'Tak. Odeślij nam głowicę, a osadzimy nowe stylisko z wybranego drewna.']],
    ['Jacek N.', 60, 'Good for a beginner?', 'Czy dobra na początek?', ['buyer', 'Marek Z.', 2, 'Yes, the wedge shape forgives a poor swing. Wear boots.', 'Tak, klinowy kształt wybacza słaby zamach. Załóż porządne buty.']],
    ['Ewa P.', 3, 'Can you engrave the sheath instead of the head?', 'Czy można wygrawerować pokrowiec zamiast głowicy?'],
  ],
  hatchet: [
    ['Maciek W.', 28, 'Can I take it on a plane?', 'Czy mogę zabrać go do samolotu?', ['forge', FORGE, 1, 'Only in checked luggage, in its sheath. Never in the cabin.', 'Tylko w bagażu rejestrowanym, w pokrowcu. Nigdy w kabinie.']],
    ['Zuza K.', 95, 'How heavy is it in total?', 'Ile waży w sumie?', ['forge', FORGE, 1, 'About 850 g with the handle, 950 g with the sheath.', 'Około 850 g ze styliskiem, 950 g z pokrowcem.']],
  ],
  'fire-poker': [
    ['Stanisław M.', 50, 'Will it fit a small wood stove?', 'Czy pasuje do małej kozy?', ['forge', FORGE, 1, 'At 75 cm it suits open fireplaces best. For a small stove it is long but usable.', 'Przy 75 cm najlepiej sprawdza się przy otwartym kominku. Do małej kozy jest długi, ale da radę.']],
    ['Lucyna T.', 130, 'Is there a matching stand?', 'Czy jest pasujący stojak?', ['forge', FORGE, 2, 'The hook rail holds it well. A stand of its own is on our list.', 'Dobrze trzyma go listwa z hakami. Osobny stojak mamy w planach.']],
  ],
  'fire-tongs': [
    ['Krzysiek B.', 20, 'Why do they ship separately?', 'Dlaczego są wysyłane osobno?', ['forge', FORGE, 1, 'They are made and sent by our partner smithy, so they come in their own parcel.', 'Robi je i wysyła nasza kuźnia partnerska, dlatego przychodzą w osobnej paczce.']],
    ['Monika J.', 85, 'Can I buy them together with a pan?', 'Czy mogę kupić je razem z patelnią?', ['forge', FORGE, 1, 'A cart holds products from one source at a time, so the tongs go in a separate order.', 'Koszyk mieści produkty z jednego źródła naraz, więc szczypce trzeba zamówić osobno.']],
  ],
  'hook-rail': [
    ['Agata W.', 16, 'How many screws hold it?', 'Na ilu śrubach się trzyma?', ['forge', FORGE, 1, 'Two on the 40 cm rail, three on the 60 cm. Screws and anchors for brick and plasterboard are included.', 'Dwie przy listwie 40 cm, trzy przy 60 cm. W zestawie są śruby i kołki do cegły oraz płyt gipsowych.']],
    ['Paweł S.', 75, 'Can it hold a 32 cm pan?', 'Czy utrzyma patelnię 32 cm?', ['buyer', 'Dagmara L.', 6, 'Mine holds the 32 and the fire skillet with no bend.', 'U mnie wisi 32 i ogniskowa, nic się nie wygina.']],
  ],
  'candle-holder': [
    ['Izabela K.', 11, 'What candle size fits?', 'Jaka świeca pasuje?', ['forge', FORGE, 1, 'Standard 22 mm table tapers. Thinner ones need a little wax at the base.', 'Zwykłe świece stołowe 22 mm. Cieńsze wymagają odrobiny wosku u podstawy.']],
    ['Tomasz G.', 1, 'Do you make a version for tea lights?', 'Czy robicie wersję na podgrzewacze?'],
  ],
  'care-oil': [
    ['Joanna P.', 7, 'Is it safe for cutting boards?', 'Czy jest bezpieczny do desek do krojenia?', ['forge', FORGE, 1, 'Yes, camellia oil is food-safe and does not go rancid on wood.', 'Tak, olej kameliowy jest spożywczy i nie jełczeje na drewnie.']],
    ['Robert M.', 65, 'How much do I use each time?', 'Ile nakładać za każdym razem?', ['forge', FORGE, 1, 'Two or three drops on a cloth for a knife. A thin film, not a puddle.', 'Dwie, trzy krople na szmatkę na jeden nóż. Cienka warstwa, nie kałuża.']],
    ['Kasia W.', 150, 'Does it work on a cast iron pan?', 'Czy nadaje się do żeliwnej patelni?', ['buyer', 'Konrad L.', 4, 'I use it on cast iron and carbon steel, both are happy.', 'Używam do żeliwa i stali węglowej, obie są zadowolone.']],
  ],
  sharpening: [
    ['Janusz K.', 10, 'Do you sharpen knives from other makers?', 'Czy ostrzycie noże innych producentów?', ['forge', FORGE, 1, 'Yes, any kitchen knife except ceramic. Serrated blades too.', 'Tak, każdy nóż kuchenny poza ceramicznymi. Także ząbkowane.']],
    ['Marta S.', 45, 'How do I send them?', 'Jak je wysłać?', ['forge', FORGE, 1, 'After you order, we email a parcel locker code and a packing guide. No label to print.', 'Po zamówieniu wysyłamy mailem kod do paczkomatu i instrukcję pakowania. Nie trzeba nic drukować.']],
    ['Piotr W.', 3, 'Is the price per knife or per parcel?', 'Czy cena jest za nóż, czy za paczkę?'],
  ],
};

export const seedQuestions: Question[] = Object.entries(raw).flatMap(([family_id, list]) =>
  list.map(([author, daysAgo, en, pl, answer], n): Question => {
    const asked_at = REVIEW_BASE - daysAgo * DAY;
    return {
      id: `${family_id}-q${n}`,
      family_id,
      author,
      text: { en, pl },
      asked_at,
      answer: answer ? { by: answer[0], author: answer[1], text: { en: answer[3], pl: answer[4] }, at: asked_at + answer[2] * DAY } : undefined,
    };
  }),
);
