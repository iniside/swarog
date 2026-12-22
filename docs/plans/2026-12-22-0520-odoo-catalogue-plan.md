# Odoo catalogue: variants, categories, tax and images
Version: 1

Priority: next
Area: erp

## Context

Owner, 2026-12-22: "narazie jak konczysz plan czy cos z roadmapy zaczynaj kolejny po prostu. a potem zrobimy jeden zbiorczy
test wszystkiego". This is SWG-576, the next Shop item after listing filters (SWG-591).
The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a shop fed by Odoo shows one card per Odoo product template with its variants, category, VAT rate and pictures, and
each variant's texts in Polish and English. The name of a product with variants is in one language, Polish when Odoo has it,
until an operator writes both (SWG-673).

Excluded: Odoo's website categories and extra gallery pictures, which need its `website_sale` module; 3D models, for
which Odoo has no field; pricelists, fiscal positions and units of measure; any Odoo older than 19, whose API is another one.

### What exists

- The adapter reads flat `product.product` rows in one call without a language, on Odoo 19's JSON-2 API.
- It reads `list_price`, the template's price. Odoo's variant price is `lst_price`, which adds the variant's extras, so a
  variant with an extra price is too cheap in the shop today. A price missing from the answer is read as zero.
- The feed already takes group, axes, category, VAT and texts (SWG-669). SWG-671 puts them on the ERP's neutral product type
  and checks them over the whole list. A field absent from a feed call clears the stored one. Price and the on-sale flag
  travel only in that call.
- A product in `erp.skipped_products` is left out of the feed and of stock.
- Each sync call has 15 seconds and the adapter's own work 14.
- `docs/reference/shop.md` already requires tax-included prices in Odoo, because an order carries the gross price.

## Decisions

- **D1 The variant's own price.** The adapter reads `lst_price`. Prices of variants with extras rise at the next sync. A
  product whose answer has no price is skipped, not sold for zero.
- **D2 Details are a second read.** Group, axes, category, texts and tax come from an adapter call of their own, with its own
  time limit, after the list that carries price and stock. A new `erp` table keeps the last good details per product. When
  the read fails, every listed product is still sent, with its fresh price and on-sale flag and the kept details; one
  without kept details goes alone. The pass does the rest of its work and ends with the error the ERP page shows.
- **D3 References by Odoo id.** Template, attribute, value and category are referenced by their record id, so a rename changes a
  label and nothing else. Axes come from the template's attributes that create variants and have more than one value; a template
  without one is a product alone. When a template lists an attribute twice or has more than three axes, its variants all
  go alone, with a note (D7).
- **D4 A variant's title names it.** Odoo gives every variant the template's name. The feed's title is that name with the axis
  values after it, so a cart and an order tell sizes apart; the group's name stays plain. Over the cap, the name part is
  shortened and the values stay.
- **D5 Languages.** The adapter asks which of Polish and English Odoo has installed and reads only those. Odoo answers a missing
  translation with the English text, so equal texts are sent once, as English when English is installed. The fields without a
  language (title, description, group name) are Polish when installed, else English, else Odoo's default. A category
  name is not translated in Odoo; it is sent as Polish, and the app falls back to it.
- **D6 Tax only when it is plain.** A VAT rate is sent for exactly one active percentage sale tax that is included in the price.
  Otherwise it is absent, never zero. A product with a tax not included in its price stays on sale, and the ERP page
  warns that Odoo will add tax on top of its orders.
- **D7 A bad detail costs only itself.** A detail over a cap is shortened or dropped, and the product syncs with the rest. A new
  `erp` table, made by SWG-671, holds a note for each product that syncs with something left out; the ERP page lists the
  notes apart from the skipped products. The tax warning of D6 is such a note. Of a family over the limit, the variants with the lowest Odoo ids stay grouped.
- **D8 Pictures by version key.** Odoo tells an attachment's checksum and size without its bytes. A new `erp` table maps that
  key to the store's hash, or to the reason the store refused the file's content, so an unchanged or refused picture is not
  downloaded again. A timeout or an unavailable store is not remembered. When the store no longer has a mapped file, it is
  downloaded once more. For this, SWG-699's adapter lists opaque version keys, not hashes. The picture is the variant's own, else the template's; when the full size is over the store's limit the
  1024-pixel one is used. The rest follows the product media plan, D3 and D3b.

### Chosen without the owner

Odoo's internal category is used, by its own name without its parents. Products with a tax not included stay on sale with a
warning. The first plan covers one picture per variant.

## Invariants

1. A failed or partial detail read never removes a stored family, category, text or rate.
2. Price, on-sale state, stock and retirements are sent in every pass whose product list was read, whatever happened to
   details or pictures.
3. The price sent is the price Odoo sells that variant for before pricelists.
4. An unchanged catalogue downloads no picture the store still has.

## Steps

### Step 1 (SWG-718): The variant's own price from Odoo [core-implementer, sonnet, medium]

D1. Tests: a variant with an extra price, one without, and an answer with no price while the rest syncs.

Done when the `erp` tests pass.

### Step 2 (SWG-719): The detail read, and families from Odoo [core-implementer, opus, medium]

D2-D4 and D7, after SWG-671. Tests: invariants 1 and 2 with the detail read failing at each of its calls, a product taken off
sale during such a failure, a single-value attribute, one that creates no variants, a repeated one, four axes, a rename,
a family over the limit, and a title at the cap.

Done when the `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-720): Categories, languages and VAT from Odoo [core-implementer, opus, medium]

D5 and D6. Tests: a missing language, equal texts, one included tax, one not included, none, several, a fixed one and a
group, and invariants 1 and 2 with each new call failing.

Done when the `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-721): Pictures from Odoo [core-implementer, opus, medium]

D8, after the fake ERP sends media (SWG-699). Tests: invariant 4, a changed picture, a refused one, one over the limit, and a hung
download after which the next stock sync runs.

Done when the `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-722): Proof against a local Odoo [test-author, opus, medium]

The ignored container test over `scripts/odoo-demo` grows a template with two axes, an extra price, both languages, a category,
an included tax and a picture. `docs/reference/shop.md` says what to set in Odoo and which access the API user needs. Part of
the owner's shared test run at the end.

Done when that test passes against the local container and the full verify is green.
