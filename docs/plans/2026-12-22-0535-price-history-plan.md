# Price history and the lowest price of 30 days
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-22: "narazie jak konczysz plan czy cos z roadmapy zaczynaj kolejny po prostu. a potem zrobimy jeden zbiorczy
test wszystkiego". This is SWG-575, the next Shop item after the Odoo catalogue (SWG-576).
The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: when a price goes down, the card and the product page show the new price, the lowest price of the 30 days before the
reduction and the percentage counted from it. When the store cannot prove that price, it shows the plain price only.

Excluded: promotions declared by an operator, coupons, a "regular" price beside the lowest one, history of ERP prices from
before this ships, price alerts (their own Shop item), and the cart and order mail, which show no reduction today.

### What exists

- The feed overwrites `store.offers` in place on every sync, also when nothing changed. One statement writes offers, in one
  transaction with `store.declare_families`. Retiring a product is a separate statement on `store.products`; sale windows
  open and close by the clock with no write.
- No feed carries a promotion or a previous price.
- The mock draws `was_price` and `lowest_30d` from numbers that break the rule: its lowest price is below the current one
  and its percentage is counted from another price.

### The rule this follows

Directive 98/6/EC art. 6a, the Polish act on price information art. 4 and the consumer office's guidance of May 2023: an
announced reduction names the lowest price of the 30 days before it; that price is the base of any percentage; each further
cut counts its own 30 days; a product offered for less than 30 days uses the time since it was first offered.
This is our reading, not legal advice. The guidance ends the period the day before the reduction; we also count the same day's
earlier prices. That never raises the shown lowest price, but it lets a product first offered today show a reduction.

## Decisions

- **D1 A history table, written on change.** One row per product and period: price, currency, price source, sale window, whether
  it could be bought, and when the row began and ended. The same values again write nothing. A price applied while its row
  held, the product was active and not retired, and its window was open, so windows need no writer.
- **D2 One recorder for both writes.** `store.declare_families`, which every feed call already runs after writing its offers, calls
  the recorder in its body and keeps its signature, so a process of the older release running beside the new one records as
  well. Retiring goes through a function that records too. The recorder takes an optional time; without one it reads the
  clock after the rows are locked. Not recorded: direct SQL, an older release's retirements, and prices sold after
  any boot of the older release, which restores its own function. After such a boot: stop it, empty both tables, start the
  new release. On the live host that needs the owner's go; `docs/reference/shop.md` says so. Triggers would close these gaps and are left to the owner.
- **D3 The claim is computed when the price changes** and kept in its own table, one row per product: the lowest price of the 30
  days before, and since when. The period runs from the start of the 30th calendar day before the reduction, in Europe/Warsaw, to
  the moment of the reduction. Every change of price or currency replaces or removes the old claim.
- **D3a A reduction starts when its price first applies**: at the write when the product is on sale, at `available_from` when the
  window is still to open, else at the write that puts the product on sale. A later write before that moment computes it
  again. A new window or flag for a price that has applied since it was last changed starts nothing. A read shows a claim only from its start.
- **D4 No proof, no claim.** There is a claim only when the new price is below that lowest price and history covers the
  period: all 30 days, or all the time since the product was first offered, when the recorder saw its creation. A period in
  which no price applied gives no claim. A product that existed before the
  recorder has unknown history until 30 full days are recorded. A currency change starts the history anew.
- **D4a A zero price** stays in the history, since checkout sells at zero, but never carries a claim. The Odoo adapter reads a
  missing price as zero today; the Odoo catalogue plan's step 1 (SWG-576) skips such a product and must be merged before this
  plan's step 1.
- **D5 A claim lasts 30 days** from the reduction; then the price is plain. A read compares with the clock, so nothing has to run.
- **D6 Reads carry a reduction or nothing.** Products, families and cards gain one optional field with the lowest price and its
  start. It is not part of `Offer`, which feeders send. Pages strike through the lowest price, label it as the law words it,
  and round the percentage down.
- **D7 Retention.** The store's existing sweep deletes rows that ended more than 400 days ago, never one a current claim needs.

### Chosen without the owner

A reduction shows by itself when the price falls, since no feed announces one. It shows for 30 days. Emptying the
history after a boot of an older release loses price evidence. Questions for a lawyer before real sales: whether an automatic
label counts as an announcement, a reduction on the day a product is first offered, and the 400 days.

## Invariants

1. Every price a customer could buy at since the recorder shipped is in the history, with the time it applied, except for the
   gaps D2 names.
2. A claimed lowest price is one that applied in the period, and nothing lower did.
3. An unchanged sync writes no row.
4. The recorder never changes what a feed call answers or writes elsewhere, and a product without a claim reads as before.

## Steps

### Step 1 (SWG-723): Recording prices and reductions [core-implementer, opus, medium]

D1-D5 without the reads. Tests, through the recorder's time: 100 to 80 to 60 (the second cut shows 80), 100 to 200 to 100 (no
claim), 100 to 60 to 70 on one day (no claim), a product on sale for under 30 days, one older than the recorder (no claim
until 30 days), a window that opens 31 days later (the claim starts then), a product that returns within and after 30 days,
one created inactive, a currency change, a zero price, and invariant 3. On the real clock: two feed calls at once.

Done when the `store` tests and `archcheck` pass, and the merge request states the time of a feed call of 500 unchanged
products before and after.

### Step 2 (SWG-724): Reductions in the reads, and retention [core-implementer, opus, medium]

D6's contract and D7, after the family reads (SWG-670). Tests: each of the four reads with and without a claim, a claim
that ran out, a variant that is not on sale, and the sweep beside a current claim.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-725): Reductions on the pages [core-implementer, sonnet, medium]

D6 on the live card and product page, after the live app shows families (SWG-672). The mock's seed gets numbers that keep the
rule, its percentage counts from the lowest price, and its cart, alerts, assistant and component library show that price beside
a struck-through one. By hand: add a new product in the fake ERP, sync, lower its price, sync again. A product
older than the recorder shows nothing for its first 30 days.

Done when typecheck, `npm test` and both builds pass and the live page shows a reduction in both languages.

### Step 4 (SWG-726): Split proof and goldens [test-author, opus, medium]

A `splitproof` check that a price cut in the fake ERP reads as a reduction through gateway-svc. Goldens for this plan. Part of
the owner's shared test run at the end.

Done when splitproof and the full verify are green.
