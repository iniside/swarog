import type { ConstraintKind, PassageKind } from '../api/contract/agent';

interface AgentSearchText {
  title: string;
  badge: string;
  thinking: string;
  understood: string;
  youAsked: string;
  constraints: string;
  constraintKind: Record<ConstraintKind, string>;
  noConstraints: string;
  picks: (n: number) => string;
  rank: (n: number) => string;
  why: string;
  sources: string;
  kind: Record<PassageKind, string>;
  add: string;
  choose: string;
  added: (name: string) => string;
  addedBody: string;
  refusedStock: string;
  refusedStockBody: string;
  refusedSource: string;
  refusedSourceBody: string;
  excluded: string;
  excludedLead: string;
  noneTitle: string;
  noneBody: string;
  tryInstead: string;
  suggestions: string[];
  browse: string;
  errorTitle: string;
  errorBody: string;
  retry: string;
  trace: string;
  traceLead: string;
  step1: string;
  step2: (shown: number, total: number) => string;
  step3: string;
  original: string;
  rewritten: string;
  terms: string;
  noPassages: string;
  score: string;
  total: string;
  parts: { relevance: string; fit: string; rating: string; price: string };
  ev: {
    rewritten: { en: string; pl: string };
    retrieved: (n: number) => { en: string; pl: string };
    ranked: (n: number) => { en: string; pl: string };
  };
}

const ev: AgentSearchText['ev'] = {
  rewritten: { en: 'The agent rewrote the query into search terms', pl: 'Agent przepisał zapytanie na słowa wyszukiwania' },
  retrieved: (n) => ({ en: `${n} passages retrieved from specs, care guides and reviews`, pl: `Pobrano fragmenty: ${n}, ze specyfikacji, instrukcji i opinii` }),
  ranked: (n) => ({ en: `${n} products ranked by relevance, fit, rating and price`, pl: `Uszeregowano produkty: ${n}, według trafności, dopasowania, ocen i ceny` }),
};

const plPicks = (n: number) => {
  if (n === 1) return 'Jedna propozycja';
  const tail = n % 10;
  const teen = n % 100 >= 12 && n % 100 <= 14;
  const word = tail >= 2 && tail <= 4 && !teen ? 'propozycje' : 'propozycji';
  return `${n} ${word}, najlepsza na początku`;
};

export const agentSearchText: Record<'en' | 'pl', AgentSearchText> = {
  en: {
    title: 'What the agent found',
    badge: 'Agent search',
    thinking: 'Reading specs, care guides and reviews',
    understood: 'Understood as',
    youAsked: 'You asked',
    constraints: 'What it took from your words',
    constraintKind: { budget: 'Budget', recipient: 'For', use: 'Use', occasion: 'Occasion', category: 'Category' },
    noConstraints: 'No budget, recipient or use stated, so the agent ranked on the words alone.',
    picks: (n) => (n === 1 ? 'One pick' : `${n} picks, best first`),
    rank: (n) => `Rank ${n}`,
    why: 'Why this',
    sources: 'Read in',
    kind: { spec: 'Specification', care: 'Care guide', review: 'Review', description: 'Description' },
    add: 'Add to cart',
    choose: 'Choose options',
    added: (name) => `${name} is in your cart`,
    addedBody: 'Nothing is reserved until checkout starts.',
    refusedStock: 'No more in stock',
    refusedStockBody: 'Your cart already holds every piece the forge has right now.',
    refusedSource: 'This one ships separately',
    refusedSourceBody: 'It comes from a partner workshop, and a cart holds pieces from one source. Finish this order first or empty the cart.',
    excluded: 'Why not these',
    excludedLead: 'Left out on purpose, so you can check the reasoning.',
    noneTitle: 'No honest match',
    noneBody: 'Nothing in the forge fits what you described. I would rather say so than show you something that does not fit.',
    tryInstead: 'Try one of these',
    suggestions: ['a gift for a father who cooks, under 400 zł', 'a pan that works on induction', 'something for the fireplace'],
    browse: 'Browse all products',
    errorTitle: 'The agent could not search just now',
    errorBody: 'The product data did not answer in time. Nothing was lost; try again in a moment.',
    retry: 'Try again',
    trace: 'Retrieval, step by step',
    traceLead: 'Shown because Under the hood is on. Agent search is proposed for the platform; in this demo it runs inside the shop.',
    step1: 'Query rewriting',
    step2: (shown, total) => (shown < total ? `Retrieved passages (top ${shown} of ${total})` : `Retrieved passages (${total})`),
    step3: 'Final ranking',
    original: 'Original',
    rewritten: 'Rewritten',
    terms: 'Search terms',
    noPassages: 'No passage matched any search term.',
    score: 'score',
    total: 'total',
    parts: { relevance: 'relevance', fit: 'intent fit', rating: 'rating', price: 'price fit' },
    ev,
  },
  pl: {
    title: 'Co znalazł agent',
    badge: 'Wyszukiwanie agenta',
    thinking: 'Czytam specyfikacje, instrukcje pielęgnacji i opinie',
    understood: 'Tak rozumiem prośbę',
    youAsked: 'Zapytanie',
    constraints: 'Co wynika z twoich słów',
    constraintKind: { budget: 'Budżet', recipient: 'Dla kogo', use: 'Zastosowanie', occasion: 'Okazja', category: 'Kategoria' },
    noConstraints: 'Bez budżetu, adresata i zastosowania, więc agent szereguje tylko według słów.',
    picks: plPicks,
    rank: (n) => `Miejsce ${n}`,
    why: 'Dlaczego to',
    sources: 'Na podstawie',
    kind: { spec: 'Specyfikacja', care: 'Instrukcja pielęgnacji', review: 'Opinia', description: 'Opis' },
    add: 'Do koszyka',
    choose: 'Wybierz wariant',
    added: (name) => `${name} jest w koszyku`,
    addedBody: 'Nic nie jest zarezerwowane, dopóki nie zacznie się zamówienie.',
    refusedStock: 'Więcej nie mamy',
    refusedStockBody: 'Koszyk zawiera już wszystkie sztuki, które kuźnia ma teraz na stanie.',
    refusedSource: 'To idzie osobną przesyłką',
    refusedSourceBody: 'Ten produkt pochodzi z warsztatu partnera, a koszyk mieści rzeczy z jednego źródła. Najpierw dokończ to zamówienie albo opróżnij koszyk.',
    excluded: 'Dlaczego nie te',
    excludedLead: 'Pominięte celowo, żeby można było sprawdzić rozumowanie.',
    noneTitle: 'Brak uczciwego dopasowania',
    noneBody: 'Nic z kuźni nie pasuje do opisu. Lepiej to powiedzieć wprost, niż pokazać coś, co nie pasuje.',
    tryInstead: 'Spróbuj tak',
    suggestions: ['prezent dla taty, który dużo gotuje, do 400 zł', 'patelnia na indukcję', 'coś do kominka'],
    browse: 'Zobacz wszystkie produkty',
    errorTitle: 'Agent nie mógł teraz wyszukać',
    errorBody: 'Dane produktów nie odpowiedziały na czas. Nic nie przepadło; spróbuj ponownie za chwilę.',
    retry: 'Spróbuj ponownie',
    trace: 'Wyszukiwanie krok po kroku',
    traceLead: 'Widoczne, bo włączony jest tryb „Pod maską”. Wyszukiwanie agenta to propozycja dla platformy; w tym demo działa w sklepie.',
    step1: 'Przepisanie zapytania',
    step2: (shown, total) => (shown < total ? `Pobrane fragmenty (najlepsze ${shown} z ${total})` : `Pobrane fragmenty (${total})`),
    step3: 'Ranking końcowy',
    original: 'Oryginał',
    rewritten: 'Po przepisaniu',
    terms: 'Słowa wyszukiwania',
    noPassages: 'Żaden fragment nie pasował do słów wyszukiwania.',
    score: 'wynik',
    total: 'łącznie',
    parts: { relevance: 'trafność', fit: 'dopasowanie', rating: 'ocena', price: 'cena' },
    ev,
  },
};
