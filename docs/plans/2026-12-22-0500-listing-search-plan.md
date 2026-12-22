# Shop listing: filters, sorting and text search
Version: 2

Priority: next
Area: store

## Context

Owner, 2026-12-22: "narazie jak konczysz plan czy cos z roadmapy zaczynaj kolejny po prostu. a potem zrobimy jeden zbiorczy
test wszystkiego". This is SWG-591, the next Shop item after product media (SWG-590).
The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a shopper narrows the listing by category, price, stock and any variant feature such as wood, sorts it by price,
finds a product by typing part of its name in Polish or English, sees how many products each filter would leave, and gets a
"did you mean" when nothing matched. A filtered listing has its own address that can be sent to someone.

Excluded, because no data exists yet: rating (SWG-606), engravable (SWG-587), a "featured" order. SWG-591 stays open for the
first two until those items add their data and filter. Also excluded: search in long
descriptions, and Polish word forms ("noże" does not find "nóż"; "nóż" and "noz" find "noże").

### What exists

- `store.listFamilies` (families step 2, SWG-670) answers cards in id order with a cursor and a limit. It has no filter.
- The live app loads the whole list and filters price and stock in the browser. The mock has the full filter panel, a search
  with folded Polish letters, category counts and the suggestion, all over its own fixed data.
- Every price is in minor units of its offer's currency, and one family may hold several currencies.
- Stock is computed by `store.available()` per product: about 12 ms for a page of 100 families over 3,000 products, but about
  360 ms when each family has 90 variants.

### Why not something else

- **A new operation**: the listing is the same resource. The existing request and answer gain optional fields, which old
  callers may omit.
- **A search table or a text index**: a second copy of names to keep in step with the feed, with operator texts and with what is
  on sale, for a catalogue of a few thousand products. It stays possible later behind the same contract.
- **`pg_trgm`**: that extension belongs to `tracker`, which refuses to boot when it lives in another schema.

## Decisions

- **D1 One read, then plain code.** A request with a filter, a sort, a query or facets reads one slim row per variant on sale
  (family, category, axes, price, currency, availability, the names a card shows) in one statement; Rust filters, sorts, counts
  and matches. A second statement loads the cards of the page by id; a family that lost its last variant in between is
  dropped from the page, and the walk goes on from the position the first read gave. No new table and no cache. A plain
  request keeps today's paging statement.
- **D2 Stock in bulk.** The slim read and both card statements get availability from joins grouped before they meet the
  products, not a call per row. That bulk form stands beside `store.available()` in the schema code, and the function stays the
  authority for orders and reservations.
- **D3 One variant must satisfy every variant filter.** Price, stock and axes are tested on the same variant, unlike the mock.
  Values of one axis are alternatives; different axes add up. Category is that of the card,
  named by its source and reference together, since a reference is unique only within a source.
- **D4 Price needs a currency.** A price bound without a currency is refused. A currency filter applies to the variant too. In
  either price order a family has one place: its first currency by code among the matching variants, then its lowest
  matching price in that currency, ascending or descending, then id. The lowest price counts variants in stock, and sold-out
  ones only when no matching variant is in stock; the card's "from" price is that same number. Currencies always go in ascending order.
- **D5 The cursor names its question.** It carries the sort, the full key of the last family (currency, price and id, or rank and
  id) and a digest of the filters and the query; a cursor from another question is refused. Asking for facets is not part
  of the question: with no filter, sort or query the cursor stays the plain family id, with or without facets. When a price changes between two pages a
  family can repeat or be missed; the page drops repeats.
- **D6 Search.** Both sides are lower-cased and folded (`ł` included). Every typed word must start a word of the family's name as
  the feed sent it, the names a card shows in either language, the titles of its variants on sale, its category or an axis
  label. Words found through a variant's title or axis must all be found on one variant that also passes the filters. Rank 0
  is a family whose name holds every word, rank 1 the rest; each rank goes by id, unless the shopper chose a price order.
- **D6a One source for shown names.** The card, the family and the slim read take the shown names from one shared SQL
  fragment. When operator texts (SWG-673) exist, they enter there and are found; the feed's own name stays
  searchable beside them. Whichever of SWG-673 and step 2 lands second tests that the operator's name is found.
- **D7 Facets on request.** The answer then holds the total and, for families, the count per category and axis value, and the
  price range per currency, and the count in stock. Each facet ignores its own filter and respects the others. Axis values merge
  by axis and value; the label is that of the first family by id.
- **D8 Suggestion.** Only when the query matches nothing even without the filters: the closest words from the same rows, by
  edit distance, and never the query itself.
- **D9 Bounds.** The operation is public, so the query's length and words, the number of filters, the facet values answered and
  the suggestion's work all have fixed caps, set in `storeapi`. At most three slim reads run at once in a process, and always
  fewer than its connection pool holds (one in a pool of two), so checkout keeps a connection; one that waits longer than a second is answered as unavailable, to be tried
  again. The design is meant for up to 10,000 variants on sale; the store logs a warning above that, and a stored index is
  then the next plan.
- **D10 The address holds the state.** The live app keeps filters, sort and query in the URL, loads further pages on demand and
  waits for a pause in typing before it asks, to stay inside the gateway's 20 requests a second. A card under a filter shows
  the price that gives the family its place under D4, and opens on that variant.

### Chosen without the owner

Filters come from whatever axes the feed sends, labelled by the feed, not only wood. A family priced in several currencies
is grouped by currency when sorted. Rating and engraving filters do not appear until their data exists.

## Invariants

1. Nothing about a variant that is not on sale shows: not in a count, a price range, a match, a suggestion or an order.
2. The bulk availability equals `store.available()`, floored at zero, for every product.
3. While nothing changes, walking the pages of any question gives each matching family exactly once.
4. A request without the new fields answers as before.

## Steps

### Step 1 (SWG-708): Filters, price order and the cursor [core-implementer, opus, medium]

D1-D5 and the caps of D9 they need. Tests: the four invariants, two variants that satisfy a pair of filters only together,
several currencies in one family in both price orders, a cursor from another question, a family withdrawn between the two
statements, and the cap on concurrent reads, also with a pool of two. The recorded reason of the cursor's conformance entry says it is only an id; it
is corrected.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass, and the merge request states the time of
a whole request at 3,000 ordinary products and at 100 families of 90 variants, both with live reservations and committed order
lines. Above 100 ms in the first case or 200 ms in the second, stop and report.

### Step 2 (SWG-709): Facets, text search and the suggestion [core-implementer, opus, medium]

D6-D9. The answer also says which variants of a card match, for D10. Tests: a first page with facets followed by a second
without; two words that match only on different variants; a well-spelled word hidden by a filter, which gets no suggestion;
invariant 1 for each new part of the answer, a facet that ignores its own filter, folded letters, a word in each
language, the caps, and a suggestion that never names a hidden variant.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass. The speed is measured later, under SWG-765
(owner, 2026-12-22).

### Step 3 (SWG-710): Filters and search in the live app [core-implementer, sonnet, medium]

D10, after the live app shows families (SWG-672). The mock's panel, chips and suggestion import its fixed data, so they are
first split into shared parts that take plain values. Then the filter panel, the search box, counts, the suggestion and "load more"
work over the server's answers. Filtering in the browser goes away. The mock demo looks as before.

Done when typecheck, `npm test` and both builds pass and, in a browser, a copied address restores the same listing, and the
back button undoes a filter.

### Step 4 (SWG-711): Split proof and goldens [test-author, opus, medium]

A `splitproof` check of one filtered and one text query through gateway-svc with the storefront key. Goldens for this plan. Part
of the owner's shared test run at the end.

Done when splitproof and the full verify are green.
