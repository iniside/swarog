import type { ContactInfo, FaqGroup } from '../../contract/help';

export const contactSeed: ContactInfo = {
  name: 'KOVAN',
  street: 'ul. Kowalska 7',
  city: '34-500 Zakopane',
  country: { en: 'Poland', pl: 'Polska' },
  phone: '+48182001234',
  phoneDisplay: '+48 18 200 12 34',
  email: 'kuznia@kovan.example',
  hours: [
    { days: { en: 'Monday to Friday', pl: 'Poniedziałek–piątek' }, hours: { en: '9:00–17:00', pl: '9:00–17:00' } },
    { days: { en: 'Saturday', pl: 'Sobota' }, hours: { en: '10:00–14:00, forge open to visitors', pl: '10:00–14:00, kuźnia otwarta dla gości' } },
    { days: { en: 'Sunday', pl: 'Niedziela' }, hours: { en: 'Closed, the fire rests', pl: 'Zamknięte, ogień odpoczywa' } },
  ],
  note: {
    en: 'We answer messages within one working day. When the hammer is going, the phone may ring a little longer.',
    pl: 'Na wiadomości odpowiadamy w ciągu jednego dnia roboczego. Kiedy pracuje młot, telefon może dzwonić trochę dłużej.',
  },
  pin: { x: 46, y: 30 },
};

export const faqSeed: FaqGroup[] = [
  {
    id: 'orders',
    title: { en: 'Orders and delivery', pl: 'Zamówienia i dostawa' },
    items: [
      {
        id: 'ship-time',
        question: { en: 'How quickly will my order ship?', pl: 'Jak szybko wyślecie zamówienie?' },
        answer: {
          en: 'Pieces in stock leave the forge within two working days. Made-to-order knives take two to three weeks; the product page always says which one you are buying.',
          pl: 'Rzeczy dostępne od ręki wychodzą z kuźni w ciągu dwóch dni roboczych. Noże robione na zamówienie zajmują dwa do trzech tygodni; strona produktu zawsze mówi, o który przypadek chodzi.',
        },
      },
      {
        id: 'delivery-options',
        question: { en: 'Which delivery options do you offer?', pl: 'Jakie są sposoby dostawy?' },
        answer: {
          en: 'Courier to your door, a parcel locker, or pickup at the forge in Zakopane. Delivery is free from 300 zł.',
          pl: 'Kurier pod drzwi, paczkomat albo odbiór osobisty w kuźni w Zakopanem. Od 300 zł dostawa jest bezpłatna.',
        },
      },
      {
        id: 'reservation',
        question: { en: 'Why does checkout show a 35-minute timer?', pl: 'Dlaczego w kasie widać licznik 35 minut?' },
        answer: {
          en: 'When checkout starts we hold your items in the warehouse so nobody else can take the last one. After 35 minutes the hold ends and the items go back on the shelf; you can simply start again.',
          pl: 'Po rozpoczęciu zakupu odkładamy rzeczy w magazynie, żeby nikt nie zabrał ostatniej sztuki. Po 35 minutach rezerwacja wygasa i towar wraca na półkę; wystarczy zacząć od nowa.',
        },
      },
      {
        id: 'tracking',
        question: { en: 'Where do I find the tracking number?', pl: 'Gdzie znajdę numer przesyłki?' },
        answer: {
          en: 'In the order details in your account, as soon as the courier accepts the parcel. We also send it by email.',
          pl: 'W szczegółach zamówienia na koncie, gdy tylko kurier odbierze paczkę. Wysyłamy go też mailem.',
        },
      },
    ],
  },
  {
    id: 'payment',
    title: { en: 'Payment', pl: 'Płatności' },
    items: [
      {
        id: 'methods',
        question: { en: 'How can I pay?', pl: 'Jak mogę zapłacić?' },
        answer: {
          en: 'By card (Visa, Mastercard) or BLIK. The payment itself happens on the payment provider\'s secure page; we never see your card number.',
          pl: 'Kartą (Visa, Mastercard) albo BLIKIEM. Sama płatność odbywa się na bezpiecznej stronie operatora płatności; numeru karty nigdy nie widzimy.',
        },
      },
      {
        id: 'blik',
        question: { en: 'How does BLIK payment work?', pl: 'Jak działa płatność BLIKIEM?' },
        answer: {
          en: 'Choose BLIK, enter the six-digit code from your banking app and confirm the payment in that app. The code is valid for two minutes.',
          pl: 'Wybierz BLIK, wpisz sześciocyfrowy kod z aplikacji banku i potwierdź płatność w tej aplikacji. Kod jest ważny przez dwie minuty.',
        },
      },
      {
        id: 'pending',
        question: { en: 'I paid, so why is my order still "pending"?', pl: 'Zapłacono, a zamówienie wciąż jest „oczekujące”. Dlaczego?' },
        answer: {
          en: 'An order becomes paid only when the payment provider confirms the money to us in the background, not at the moment you return to the shop. That usually takes seconds, sometimes a few minutes. You do not need to pay again.',
          pl: 'Zamówienie staje się opłacone dopiero wtedy, gdy operator płatności potwierdzi nam wpłatę w tle, a nie w chwili powrotu do sklepu. Zwykle trwa to kilka sekund, czasem kilka minut. Nie trzeba płacić drugi raz.',
        },
      },
      {
        id: 'invoice',
        question: { en: 'Can I get a VAT invoice?', pl: 'Czy mogę dostać fakturę VAT?' },
        answer: {
          en: 'Yes. Tick "I need an invoice" at checkout and enter the tax number. The invoice arrives with the shipping confirmation.',
          pl: 'Tak. W kasie zaznacz „Potrzebuję faktury” i podaj NIP. Faktura przyjdzie razem z potwierdzeniem wysyłki.',
        },
      },
    ],
  },
  {
    id: 'returns',
    title: { en: 'Returns', pl: 'Zwroty' },
    items: [
      {
        id: 'return-window',
        question: { en: 'How long do I have to return something?', pl: 'Ile jest czasu na zwrot?' },
        answer: {
          en: 'Thirty days from delivery, no reason needed. Start the return from the order in your account and we will send a label.',
          pl: 'Trzydzieści dni od dostawy, bez podawania powodu. Zwrot zaczyna się od zamówienia na koncie, a etykietę wysyłamy my.',
        },
      },
      {
        id: 'refund-time',
        question: { en: 'When will I get my money back?', pl: 'Kiedy wrócą pieniądze?' },
        answer: {
          en: 'We refund the day the parcel reaches the forge. The bank usually needs three to five working days to show it on your account.',
          pl: 'Zwracamy pieniądze w dniu, w którym paczka dotrze do kuźni. Bank zwykle potrzebuje trzech do pięciu dni roboczych, żeby pokazać je na koncie.',
        },
      },
      {
        id: 'custom-return',
        question: { en: 'Can I return a personalised knife?', pl: 'Czy można zwrócić nóż z personalizacją?' },
        answer: {
          en: 'An engraved or made-to-measure piece cannot be returned without a defect, but it is covered by a lifetime warranty on the forging.',
          pl: 'Rzeczy z grawerem lub robionej na wymiar nie da się zwrócić bez wady, ale obejmuje ją dożywotnia gwarancja na kucie.',
        },
      },
    ],
  },
  {
    id: 'care',
    title: { en: 'Care', pl: 'Pielęgnacja' },
    items: [
      {
        id: 'rust',
        question: { en: 'My carbon-steel knife has orange spots. Is it ruined?', pl: 'Na nożu ze stali węglowej są rude plamki. Czy jest zniszczony?' },
        answer: {
          en: 'No. Rub the spots off with a cork and a little care oil, then dry the blade after every wash. Over time a grey patina forms and protects the steel.',
          pl: 'Nie. Zetrzyj plamki korkiem z odrobiną oleju do pielęgnacji, a po każdym myciu wycieraj ostrze do sucha. Z czasem pojawi się szara patyna, która chroni stal.',
        },
      },
      {
        id: 'dishwasher',
        question: { en: 'Can the pans go in the dishwasher?', pl: 'Czy patelnie można myć w zmywarce?' },
        answer: {
          en: 'Please do not. Rinse with hot water, dry on the hob and wipe with a drop of oil. The seasoning gets better with every use.',
          pl: 'Lepiej nie. Wystarczy przepłukać gorącą wodą, osuszyć na palniku i przetrzeć kroplą oleju. Warstwa ochronna z każdym użyciem robi się lepsza.',
        },
      },
      {
        id: 'sharpening',
        question: { en: 'How does the sharpening service work?', pl: 'Jak działa usługa ostrzenia?' },
        answer: {
          en: 'Book it in the shop, send the knife in the box we provide, and it comes back within a week with a fresh edge.',
          pl: 'Zamawia się ją w sklepie, nóż wysyła w pudełku od nas, a wraca w ciągu tygodnia ze świeżo wyprowadzonym ostrzem.',
        },
      },
    ],
  },
  {
    id: 'business',
    title: { en: 'Business customers', pl: 'Klienci firmowi' },
    items: [
      {
        id: 'b2b-account',
        question: { en: 'Do you sell to restaurants and shops?', pl: 'Czy sprzedajecie restauracjom i sklepom?' },
        answer: {
          en: 'Yes. A business account gives net prices, volume discounts, payment by invoice and several users with their own roles.',
          pl: 'Tak. Konto firmowe daje ceny netto, rabaty od ilości, płatność przelewem na fakturę i kilku użytkowników z własnymi rolami.',
        },
      },
      {
        id: 'b2b-terms',
        question: { en: 'What payment terms do business accounts get?', pl: 'Jakie terminy płatności mają konta firmowe?' },
        answer: {
          en: 'Fourteen or thirty days, within the credit limit agreed for your company. Orders above a set amount can wait for a manager\'s approval.',
          pl: 'Czternaście albo trzydzieści dni, w ramach limitu kredytowego ustalonego dla firmy. Zamówienia powyżej ustalonej kwoty mogą czekać na akceptację kierownika.',
        },
      },
      {
        id: 'b2b-bulk',
        question: { en: 'Can I order by pasting product codes?', pl: 'Czy można zamówić, wklejając kody produktów?' },
        answer: {
          en: 'Yes, the bulk order page takes a list of codes and quantities and checks each line against live stock.',
          pl: 'Tak, strona zamówień hurtowych przyjmuje listę kodów i ilości, a każdą linię sprawdza z aktualnym stanem magazynu.',
        },
      },
    ],
  },
  {
    id: 'demo',
    title: { en: 'About this demo', pl: 'O tym demo' },
    items: [
      {
        id: 'real',
        question: { en: 'Is KOVAN a real shop?', pl: 'Czy KOVAN to prawdziwy sklep?' },
        answer: {
          en: 'No. KOVAN is a demonstration. Nothing is sold, nothing is charged and no message leaves this page. It shows what a shop built on the Swarog platform can do.',
          pl: 'Nie. KOVAN to demonstracja. Nic tu nie jest sprzedawane, nic nie jest pobierane i żadna wiadomość nie opuszcza tej strony. Pokazuje, co potrafi sklep zbudowany na platformie Swarog.',
        },
      },
      {
        id: 'hood',
        question: { en: 'What does "Under the hood" show?', pl: 'Co pokazuje tryb „Pod maską”?' },
        answer: {
          en: 'It shows the events passing between the shop, the Swarog platform, the Odoo warehouse and the Stripe payment provider as you click, in plain words and as raw data.',
          pl: 'Pokazuje zdarzenia, które przepływają między sklepem, platformą Swarog, magazynem Odoo i operatorem płatności Stripe w trakcie klikania, prostymi słowami i jako surowe dane.',
        },
      },
      {
        id: 'states',
        question: { en: 'How can I see the rare cases, like a payment after cancellation?', pl: 'Jak zobaczyć rzadkie sytuacje, na przykład wpłatę po anulowaniu?' },
        answer: {
          en: 'Open the demo bar at the top and pick a state. It jumps straight to the screen, including slow, empty and offline backends.',
          pl: 'Otwórz pasek demo na górze i wybierz stan. Przeniesie od razu do właściwego ekranu, także z wolnym, pustym albo niedostępnym zapleczem.',
        },
      },
      {
        id: 'agent',
        question: { en: 'Can the assistant pay for me?', pl: 'Czy asystent może zapłacić za mnie?' },
        answer: {
          en: 'No. The assistant can search, compare and fill the cart, and every step it takes can be undone. Payment is always confirmed by a person.',
          pl: 'Nie. Asystent może szukać, porównywać i uzupełniać koszyk, a każdy jego krok da się cofnąć. Płatność zawsze potwierdza człowiek.',
        },
      },
    ],
  },
];
