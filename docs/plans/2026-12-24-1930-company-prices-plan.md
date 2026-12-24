# Company prices and VAT in the shop
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-24: "możesz kontynuować", the go for the next roadmap items, with the function working in the monolith and the contract borders kept as what matters now. This takes SWG-618 and the first part of SWG-634. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: every order shows its net amount and VAT. A signed-in customer who buys for a company sees that company's prices with quantity breaks, orders at them, and the order names the company to the operator and the ERP.

Built and tried with the fake ERP. Reading price lists from Odoo and writing a company customer there is an issue of its own, because the names of its fields must first be checked against a running Odoo. Excluded as well: invitations, roles and spending limits (rest of SWG-634), the pages under /b2b (SWG-623), invoices (SWG-621), payment on terms (SWG-622), ordering by code (SWG-619), approvals (SWG-620), the check of a VAT number in a public register.

### What exists

- A product has one offer with one gross price in minor units. A VAT rate (`product_details.vat_rate_bp`) may be known and is shown on the product page only. A delivery method has a gross price and no rate.
- One rule, `price_cart`, prices the quote and the checkout. An order's total is the sum of quantity times `unit_price` plus the delivery; partial refunds, returns and the ERP's check of the paid amount rely on that.
- The quote is public and the same for every caller. The checkout locks the products, prices again and compares the total the customer was shown.
- `store` calls no other module. `erp` calls `store` and `shipping`.
- Nothing in the backend knows a company or its VAT number. `groups` lets any user make a group and is not part of the shop's profile; `accounts` holds one person's private data. Neither fits, so companies get a module of their own.
- The lowest price of 30 days reads `store.offers` only.

## Decisions

- **D0 Only new tables, indexes and functions.**
- **D1 Gross stays the stored amount.** Net and VAT are derived from it per VAT rate on the whole document: the gross amounts of one rate are summed, and the net is that sum divided by one plus the rate, rounded half up. The VAT is the difference, so net and VAT always add up to the gross.
- **D2 VAT on every order.** A delivery method may get a VAT rate, set by the operator in the admin and kept in a new table. An order keeps the rate of each line and of its delivery as they were when it was made, in new tables. The quote and the order answer an optional breakdown: net, VAT and gross per rate, and in total. A quote without a chosen delivery gives it for the products only, as its total does. It is left out, never guessed, when the rate of a line or of a delivery that costs something is not known, and for orders made before. A rate of 0 is known.
- **D3 A module `companies`** owns companies and who may buy for them. A company is a name, a Polish VAT number (NIP, ten digits with a right check digit, one company per number), an address, and on or off. The operator makes and changes companies in the admin and adds existing accounts as buyers; a deleted account leaves its companies and cannot be added again, also when the deletion arrives during the adding. One account may buy for several companies.
  - A customer asks for "my companies": those that are on.
  - Other modules ask, over a call that is never reachable from the browser: may this user buy for this company, answered with its name, number and address; and the company with this number.
- **D4 Price lists live in `store`**, because the quote and the checkout need them beside the offers. A list has a source, a reference, a name and a currency; a row is a product, a least quantity and a gross price. The ERP feeds them through a new internal contract of `store`, in batches of a limited size. The rows of a run are used only when the run is finished, all at once; until then the last finished run counts, and an older run cannot overwrite a newer one. A finished run also takes away the lists it does not name, and their companies pay the public price. A row for an unknown product is skipped and comes with a later run; of two rows of one product and quantity the lower price counts.
  The lists go in a pass of their own after the catalogue, as media do; its failure holds up no product, stock or parcel report. The fake ERP has lists of its own with breaks. An adapter without lists feeds none.
  The operator assigns one list to a company on a new page of `store`, by the company's VAT number. The number only finds the company; the assignment is kept by the company's id.
- **D5 The price rule.** For a company with a list in the currency of the offers, the price of a product is the lowest of the public price and of every row whose least quantity is reached by all pieces of that product in the cart. So a company never pays more per piece than the public price. Without a list the public price stays.
  Product sets and promo codes do not apply to an order for a company; a code is refused with a word of its own. The delivery is free from the threshold on the company's prices, and when the company's prices would take the total below the smallest payable one, the public prices count for the whole cart, as no set applies then.
  A product or a paid delivery without a known VAT rate cannot be ordered for a company; the quote and the checkout say so with a word of their own and name the lines.
- **D6 New calls instead of a changed quote.** The public quote stays public and unchanged. Two new calls for signed-in customers take a company: the prices of named products with their breaks, and a quote of a cart. These calls and an order for a company also answer the net price of a piece and of a line, counted by `store`; the page never counts VAT. `start_checkout` gets an optional company and then needs the total the customer was shown.
  `store` asks `companies` only when a request names a company, before its transaction opens. The checkout first looks for the order of the key and answers it without asking; only a key without an order asks. An answer "no" is a refusal; no answer is "unavailable" with a word that says that this request made no order, and the page repeats under the same key. A customer who buys privately never depends on `companies`.
  A repeated checkout with the same key and another company, none included, is refused as one with another code is.
- **D7 The order keeps the company** in a new table: its id, name, number and address as they were. The buyer, the operator and `Orders::find_order` see them. `OrderPaid` gets only an optional company id, never the name or number; the ERP reads the rest with `find_order` when it makes the sales order. Any error of `find_order`, `NotFound` included, no order, and an order without the company that the event named all mean: wait and try again; such an order is never made as a private one. The company on an order and at the ERP stays when the buyer's account is deleted. The Odoo adapter parks an order for a company with a clear reason until its own issue is done.
  **Upgrade order.** An older `store` or `erp` would silently treat a company's order as a private one, and the shown total does not catch it when the prices are equal. So the operator makes the first company only when every `companies`, `store`, `erp`, admin and gateway process and the page run this version, and the admin page says so. The live storefront role gets the new operations then.
- **D8 The page.** Whoever may buy for a company chooses "for me" or the company in the header. The choice is kept in the browser for the account and forgotten at sign-out; a company that is gone or off falls back to "for me" and says so. A cart is the same in both; an unfinished order belongs to the choice it was made with, and another choice replaces it as another delivery method does.
  Buying for a company, the product page, the cart, the checkout and the order show net amounts first with the gross beside them, and the amount to pay is always named as gross. The product page shows the breaks. No reduction label and no lowest price of 30 days is shown on a company's price. The listing keeps the public prices and says so.
  Everybody sees "including VAT" with the amount in the checkout and on the order when the breakdown is there.

### Chosen without the owner

Gross as the base, so a net price per piece times the quantity may differ from the net of the document by small amounts. VAT rounded per rate on the document. No sets and no codes on a company's order, although a set may then be cheaper when bought privately. No sale to a company without a known VAT rate. The operator, not the customer, makes companies and assigns lists. Returns of a company's order work as for a private person. An accountant should confirm the rounding, the rate of the delivery and what a company must be shown.

## Invariants

1. A customer who buys for no company gets the prices, totals and refusals of today; only the optional VAT breakdown is new.
2. Nobody sees or gets the prices of a company they may not buy for.
3. The public offers, their price history, the listing and the price alerts never contain a company's price.
4. The company, the prices and the total on the order, in the admin and at the ERP are the same.
5. The sum of the lines and the delivery is the order's total, for a company too.

## Steps

### Step 1 (SWG-920): VAT on every quote and order [core-implementer, opus, high]

D1 and D2 in `store` with the contract and the rate of a delivery method in the admin. Tests: one rate and several, rounding, an unknown rate of a line and of a delivery, a free delivery without a rate, a rate of 0, an order made before, a rate changed after the order, a line split by a set, a code.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-921): The module `companies` [core-implementer, opus, high]

D3 without the admin page: contract, module, `cmd/companies-svc`, the monolith's shop profile, the fleet and the lists the `add-game-module` skill names. It needs no other step. Tests: the check digit, one number twice, spaces and dashes in a number, a company switched off, an account added twice, a stranger, a deleted account in both orders.

Done when the module's tests, `conformancecheck`, `archcheck`, `topiccheck` apart from its goldens and `requirecheck` pass, and the monolith and `companies-svc` build.

### Step 2b (SWG-922): Companies in the admin [core-implementer, sonnet, medium]

The page of D3 for companies and their buyers, with the note on the upgrade order. After step 2. Tests: each refused field, an unknown account, two operators at once, an operator without the right.

Done when the `companies` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-923): Price lists in `store` [core-implementer, opus, high]

The tables and the internal contract of D4. After step 1. Tests: a run in several batches, one that breaks off, an older run after a newer one, a list a run no longer names, a row for an unknown product, two rows of one product and quantity, reading while a run finishes.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 3b (SWG-924): Price lists from the ERP [core-implementer, opus, high]

The feed of D4 in `erp` and the fake ERP's lists with a form and demo data. After step 3. Tests: more rows than one batch, an adapter without lists, an adapter that fails half way, a `store` that does not know the call, the other passes beside a failing one.

Done when the `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-925): The prices and the quote of a company [core-implementer, opus, high]

D5 and the two new calls of D6. After steps 2 and 3. Tests: each break and one piece below it, one product in two lines of the cart, a list price above the public one, no list, a list in another currency, a code, a set, a total under the smallest payable, an unknown VAT rate, a stranger, a company switched off, `companies` not answering. The storefront role gets both calls and "my companies".

Done when the `store`, `storeapi` and `apikeys` tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 4b (SWG-926): Assigning a price list [core-implementer, sonnet, medium]

The page of `store` in the admin that shows the lists and gives one to a company by its number. After step 4. Tests: an unknown number, a company switched off, a changed and a removed assignment, two operators at once, `companies` not answering.

Done when the `store` tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-927): The company of an order, and the ERP [core-implementer, opus, high]

D7 before anything can make such an order: the table, the company on `Order` with its net amounts, the optional field of the event, the ERP's side with the fake sales order and the Odoo adapter parking it. After step 4. Tests: an event without the field, `find_order` failing, answering nothing and answering an order without its company, the parked order, the numbers on the fake sales order, a deleted buyer.

Done when the `store`, `storeapi`, `storeevents` and `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 5b (SWG-928): The checkout for a company [core-implementer, opus, high]

The checkout of D6 and the company on the order's page in the admin. After step 5. Tests: the same rule as the quote, a missing shown total, a price that changed since the quote, a repeat with another company and with the same one, also after the buyer was removed and while `companies` does not answer, a buyer removed after the quote, `companies` not answering, a partial refund and a return.

Done when the `store`, `storeapi` and `shipping` tests, `conformancecheck` and `archcheck` pass.

### Step 6 (SWG-929): VAT in the live shop [core-implementer, sonnet, medium]

The last paragraph of D8, in both languages. After step 1.

Done when typecheck, `npm test` and both builds pass.

### Step 6b (SWG-930): Buying for a company in the live shop [core-implementer, opus, high]

The rest of D8, and in the mockup the same rule for breaks in the cart as on its product page. After steps 5b and 6. Tests: no company, one and several, a change of the choice with an unfinished order and with the browser's back button, a company that is gone, each word of D5 and D6, sign-out, a reload, a page newer than the service.

Done when typecheck, `npm test` and both builds pass, and an order for a company and a private one are followed in the browser on the local monolith to the fake ERP.

### Step 7 (SWG-931): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a company, its list, a quote, an order and its sales order at the ERP. Goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
