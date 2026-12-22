# Product families: variants, categories, attributes and store texts
Version: 4

Priority: next
Area: store

## Context

Owner, 2026-12-22, on work after the storefront-live-catalogue plan: "mozesz po prostu po skonczeniu wwziasc kolejny element
roadmpy, zobic plan i zaczac go implementowawc". The next item is SWG-574, named before as the one that images (SWG-590),
filters (SWG-591) and the Odoo sync (SWG-576) wait for. The owner did not see this plan before the work started; the
choices made for them are listed under **Chosen without the owner**.

Outcome: a shopper sees one card for "Chef's knife", not one per size, and picks the size, wood and finish on its page, each
with its own price and stock. The page shows the category, specs, care text, badge and VAT rate in Polish and English when
the shop has them. An operator writes those texts in the admin; an ERP sync never overwrites them.

Excluded: reading any of this from Odoo (SWG-576), price history (SWG-575), images and 3D (SWG-590), server-side filters,
sorting and search (SWG-591), creating own products (SWG-527), service products (SWG-668), engraving on a cart line (SWG-587),
ratings and reviews (SWG-606).

### What exists

- `store.products` with one `store.offers` row each; the feed upserts both in one transaction and overwrites title and
  description every time (`modules/store/src/catalog.rs`). Orders, reservations and stock name a product id.
- `ProductDecl` carries reference, kind, title, description and offer. The fake ERP keeps its products in
  `erp.fake_products`; the Odoo adapter reads flat `product.product` rows.
- The store admin page lists products read-only (`modules/store/src/admin.rs`).

### Why not extend something else

- **Columns on `store.products`** would put operator texts in rows the sync overwrites, and need an `ALTER` on live tables.
- **A new catalogue module** would split a product from its price and stock, which checkout locks together.
- **`storage`** holds a user's own objects, not shop content.

## Decisions

- **D1 A variant is a product.** Cart, order, stock and price keep naming one product id. A family only groups products of
  one source. A product in no group is a family of one, whose id is the product's id. `get_family` takes a family id or the
  id of any of its products, so links to a product keep working when it joins a group.
- **D2 New tables only.** Families, membership with axis values, categories, feed texts, operator texts and VAT get their own
  tables in schema `store`. No existing table or row changes, and there is no backfill.
- **D3 The feed gives structure, in the same call.** `ProductDecl` gains optional fields: group (reference, name), axis values
  (axis, value, labels), category, VAT rate and texts per language. They are written in the transaction that upserts the
  product. A feeder that sends none behaves as today. A family is keyed by source and group reference and its row is never
  deleted, so its id and links survive a group that empties and returns. When a call gives a product axis values that
  another stored product of the family holds, the incoming one wins and the other becomes a family of one until it is
  declared again; only a duplicate inside one call is `Invalid`. A call of 500 products with every field at its cap,
  JSON-escaped, stays under the edge's `MAX_FRAME`; the caps are chosen for that. A family has a maximum number of variants,
  and the list returns card data without the long texts.
  To keep the caps useful, the new text fields refuse control characters other than newline and tab (JSON spends six bytes
  on each), so the call that must fit is the largest the store accepts. A product has at most three axes; texts longer than
  the feed's caps come from the operator (D4).
- **D4 The operator gives the shop's words, in separate rows.** Per family: name, tagline, description, care and badge per
  language, tags and specs. The sync never writes them. In a read an operator value wins over the feed value, field by field;
  an empty one falls back to the feed. The answer is already merged and does not say which side a value came from.
  Texts written on a product standing alone are kept under its product id: when it joins a family without operator texts of
  its own, the read uses those of the member with the lowest product id that has some.
  A member lends its texts only once it is released: not while its sale starts in the future, nor while it is switched off. A
  member the ERP retired still lends them. Texts saved on the family itself always show.
- **D5 Two public reads.** `Storefront::list_families` (paged by family) and `get_family` are `auth = "none"` and join the
  `dev-storefront` role. Not `dev-client`: its policy would pass the 4096-byte check on the live `apikeys.roles` table. `list_products` and `get_product` stay: `/shop` and the cart read one product.
- **D6 A missing text is absent.** A text is Polish, English or both. The store returns what it has; the app shows the other
  language when one is missing. Nothing is translated by machine.
- **D7 VAT is information here.** The rate is shown, prices stay gross, and order lines do not change.

### Chosen without the owner

The operator's text wins over the ERP's. Service products wait, because `kind = 'service'` changes a constraint on a live
table. Own products still cannot be created. The demo's families come from the fake ERP.

## Invariants

1. One family holds products of one source only; a product is in at most one family.
2. Two products of one family never have the same axis values, also after a replaced variant or a swap within or across calls.
   One bad ERP product never stops the sync of the other products, stock or retirements.
3. A retired or off-sale variant is not offered in a family, and a family with none left is not listed.
4. A sync after an operator edit leaves every operator value as it was and still shown, also when the product joins or leaves
   a family.
5. A paged walk over families returns each family once while nothing changes, never split across pages.
6. An existing product with no new data reads as before through `list_products` and `get_product`.

## Steps

### Step 1 (SWG-669): Families in the store contract, schema and feed [core-implementer, opus, medium]

D1 to D3: the contract types, the tables, the enriched upsert, the limits and the conformance classification of the new
fields. The family view has every field from the start, tagline, care, badge, tags and specs included, all optional, so
step 5 changes no contract. Tests: invariants 1, 2 (store side) and 6, a product that moves between groups or leaves one, a
group that empties and returns, a full batch against the frame limit, and a feeder that sends no new field.

Done when the `store`, `storeapi` and `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-670): Public family reads [core-implementer, opus, medium]

D5 and D6: both reads, each in one database round trip, the two dev roles, `opscatalog` and `docs/reference/shop.md`.
Tests: invariants 3 and 5, a family of one, `get_family` by a variant's id, and an unknown id.

Done when the `store`, `storeapi`, `apikeys` and `opscatalog-gen` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-671): Fake ERP with variants and a demo catalogue [core-implementer, sonnet, medium]

The fake ERP keeps group, axis values, category, VAT and texts in its own new table and feeds them. The ERP's neutral product
type carries them. The sync checks the store's limits and duplicate axis values over the whole list. A product whose reference,
title, price or currency is bad is skipped as today, in `skipped_products`. A bad optional detail never skips a product:
it is shortened or dropped, the product syncs with its price and stock, and a new `erp` table keeps a note the ERP page
lists apart from the skipped ones. Of products with the same axis values, and of a family over its limit, the extra ones go
alone, with a note. One button on the fake ERP's admin page loads a small KOVAN catalogue: several families, one of them with
two axes, one product alone, one variant sold out; `UILayout/redesign/erp.html` shows it. Tests: invariant 2's sync half, with
one duplicate and each limit while the rest syncs, and a NUL byte in an existing text field.

Done when the `erp` tests, `conformancecheck` and `archcheck` pass and a sync after the button stores those families. Reading them
through `list_families` is checked once SWG-670 is merged, in step 4 at the latest.

### Step 4 (SWG-672): Live app on families [core-implementer, sonnet, medium]

The live listing shows one card per family with "from" the lowest price among its variants in stock (among all on sale when
none is in stock), and the product page picks a variant by its axes,
with its price, stock and address. Category, specs, care, badge and VAT rate are drawn when present; specs, care and badge appear once step 5 lets an operator
write them.

Done when typecheck, `npm test` and both builds pass and the demo catalogue works in a browser, signed out.

### Step 5 (SWG-673): Operator texts in the store admin [core-implementer, opus, medium]

D4: the operator tables, the merge in both reads, the edit form per family on the store admin page with its mockup in
`UILayout/redesign`, and removal of what an operator emptied. Tests: invariant 4 with a product joining and leaving a family, the field-by-field fallback, and a caller
without the page's write permission.

Done when the `store` tests, `conformancecheck` and `archcheck` pass and an edited text shows on the live product page after
a sync.

### Step 6 (SWG-674): Split proof and goldens [test-author, opus, medium]

A `splitproof` check that a fake ERP family with two variants reads through gateway-svc with the storefront key. Bless the
public-api and contract goldens for this plan. Runs together with step 6 of the storefront-live-catalogue plan.

Done when splitproof and the full verify are green.
