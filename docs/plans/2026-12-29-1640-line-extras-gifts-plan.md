# Shop: engraving, gift wrap and gift options
Version: 1

Priority: later
Area: store

## Context

SWG-587 of the shop's roadmap. The owner, 2026-12-28 and 29: finish the roadmap items one after another; the shop is a showcase to sell the shop itself. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer adds an engraving with a text, or gift wrap, to a line of the cart and sees its price. The order keeps what was sold, and the ERP gets it with the text. On the way to the payment a customer can say that the order is a present: a message, a wished day, no prices in the parcel, and somebody else's address. The operator sets up the extras in the admin for any catalogue.

Excluded: extras in company orders and in subscriptions, a picture or a file to engrave, a preview of the engraving in 3D, a printed slip, holding a parcel until a day, services sold alone (SWG-668), extras chosen after the checkout.

### What exists (code of git `389ade790`)

- `CartLine {product_id, quantity}` (`api/store/api/src/lib.rs:54`); the cart lives in the browser. A quote answers lines in the order asked, and one product in two lines stays two lines (`quote.rs:39`). Stock is reserved by product, so two lines are safe.
- Sets, codes and company prices pool the pieces of a product and rely on one list price per product in a cart (`modules/store/src/set_rule.rs:20`, `promo_rule.rs:116`, `cart_rule.rs:248`).
- `total` is products plus delivery (`modules/store/src/orders.rs:777`). One asked line may become several order lines when a set or a code parts its pieces (`orders.rs:809`).
- A repeated checkout is compared by product and quantity (`orders.rs:276`).
- A delivery method has an operator's price, names, VAT rate and ERP product, and the order keeps a copy in tables of its own (`order_delivery.rs`, `admin_delivery.rs`). Extras follow this pattern.
- The ERP job parks an order whose lines and delivery do not add up to `total` (`modules/erp/src/worker.rs:102`). It reads the address from `shipping` and the company from `find_order` when it sends (`worker.rs:306`).
- A partial refund is limited by the value of the named pieces, of all lines, of the delivery and of the order (`partial_refunds.rs`). `loyalty` earns on the lines and takes back by `lines_amount`.
- `shipping` keeps the address and the buyer's email, deletes both with the account, and sends every order mail to the buyer. A return takes any line (`returns.rs:171`).
- The live cart is keyed by product and reads a stored cart with one product twice as empty (`UILayout/shop/src/live/cart.ts:66`).
- The mockup plan proposed engraving and wrap as service products added as lines (`docs/plans/2026-12-20-1410-kovan-shop-mockup-plan.md`, D9 (2), marked proposed). `products.kind` allows only `physical`, so this would need a change of a live table (SWG-668). The mockup also contradicts itself: the cart adds the price once per line, the configurator per piece.

## Decisions

- **D1 An extra belongs to a line and is no product.** `CartLine` gets an optional list `extras` of `{key, text}`; a line without it is what it is today. This replaces D9 (2) of the mockup plan, which step 1 marks so. Services sold alone (SWG-668) stay products and do not use offers.
- **D2 The offer** is the operator's: key, names and a short description in Polish and English, price and currency, VAT rate (required), ERP product, whether it takes a text and how long, whether it takes away the right to send the piece back, where it applies (every product, named categories or named products), and a switch. An offer that was sold is switched off, never deleted. While the shop's products come from an ERP every offer needs an ERP product, also a free one. The ERP product of an offer, switched on or off, is not goods: the one rule that hides the products of delivery methods (`is_goods!` in `modules/store/src/delivery.rs`) hides these too.
- **D3 The price is per piece.** Two wrapped knives are two wraps.
- **D4 Extras stand beside the price of the goods.** `unit_price`, sets, codes, company prices, the threshold of free delivery and points count the goods only, as now. The smallest payable amount is judged with the extras. `total` is goods, extras and delivery. The quote answers the extras of each line and their sum in optional fields; `products_total` and the order's `lines_total` stay the goods, and the order tells the sum of the extras as well. VAT counts each extra at its own rate in the same summary. An extra that cannot be had does not stop a quote: the answer names the line, the extra and the reason, and counts the rest.
- **D5 The text** is one line, trimmed, 1 to the operator's length (at most 100 characters): letters, digits, spaces and simple punctuation; no control characters, no invisible ones (`invisiblechars`, as in `shipping`) and no emoji. The server decides and answers a fixed word; the page only helps. A quote needs no text, a checkout does.
- **D6 The order keeps what was sold** in `store.order_line_extras` (order, index of the line, key, names, price, VAT rate, ERP product, right to return, text). When an asked line becomes several order lines, each carries the extras for its own pieces. The repeat check joins neighbouring lines only when product, extras and texts are all the same, and a repeat with another extra or text is not the same checkout. The page sends the lines in the same order to the quote and the checkout. Offers and texts are judged after the search for the earlier order, so an extra switched off since does not refuse a repeat. Writing a text takes the lock of the purge of deleted accounts and is refused after it.
- **D7 Refused with a fixed word** by a checkout: an unknown or switched off extra, one that does not apply to the product or is in another currency, one twice in a line, a missing or wrong text. A quote answers the same words beside the line and the extra (D4), and never asks for a text. Any extra in a company order, a company quote, an approval or a subscription is refused as a whole. A checkout with extras needs the total the customer was shown. The page compares the extras of the order it gets with those it asked for and does not go on to the payment when they differ, as with a company an older store ignored.
- **D8 The event** `store.order_paid` gets optional extras on a line: key, price per piece, ERP product and whether there is a text, never the text. `erp` keeps them in a table of its own, written with the job, as the delivery: the sync waits only for the stock of the goods. It makes a line of the sales order for each extra with the quantity of its line, at price 0 too, and the sum check counts them. The text and the name go into the description of that line. `erp` asks `find_order` for them when it sends, and sends only when every extra of the event and every text it announces is answered; otherwise the job waits, and once the deletion of the buyer arrives it ends as such an order does today. A job written by an older `erp` has no extras: it stays parked and says so, and the operator creates the order by hand with the order id as its reference and tries again. An older job with only free extras cannot be told apart; invariant 7 keeps such jobs from arising.
- **D9 Refunds.** A whole refund is the total, as now. Who asks for a partial refund says how much of `lines_amount` is for extras, in an optional `extras_amount` that is part of what a repeated key compares; the refund dialog of an order with extras fills it in, and a return leaves it out, so its goods count first.
  - It is at most the extras of the order not yet given back and, with pieces, also at most the extras of those pieces. With pieces the rest is at most their goods; without pieces the rest is bound only by what is left of the payment, as today. A refund that is not `failed` counts as given back.
  - A caller that does not say it: the goods first (with pieces theirs, without pieces those of the order not yet given back), then the extras within the limits above. What is left above both is refused with pieces; without pieces it is as today and counts as goods. For an order without extras nobody says it, and everything is as today.
  - A refund of an extra alone names no pieces.
  - The split is kept beside the refund and never counted again. What the caller said, or that it said nothing, is kept beside the refund and beside a refusal, and a repeated key compares that. Without a row nothing was said. New parameters mean a new SQL function; the old one stays and calls it.
  - When a refund fails and a share stays on a gift card (SWG-1069), one SQL function says how much of that share is goods, extras and delivery, in this order. The events tell the extras part; `failed` tells of the share both the part for goods and extras together and the part for extras. If SWG-1069 already splits the share between lines and delivery, its split stays and only the lines are parted further, goods first. `loyalty` counts the goods part only.
- **D10 Returns.** A line with an extra that takes away the right to return can be sent back by the customer only as `Damaged`, `WrongItem` or `NotAsDescribed`; a return has one reason, so with another reason the plain lines go in a return of their own, and the page says so. An operator who opens a return is not bound by it. The page tells the rule before buying and on the order. In `shipping` `return_lines.unit_price` holds what was paid for a piece with its extras, so the value, the limit and the proposed amount count them; `store` alone splits the refund (D9).
- **D11 A present** is told together with the address, in one call: `{message, wished day, hide prices}` as an optional part of `shipping.set_address`, kept in a table keyed by the order that goes away with the address.
  - Without a present in the call the stored one stays; an explicit empty one removes it. `set_address_from_book` brings none.
  - Once the order is paid or its address was handed to the ERP, another present is refused with a fixed word; adding one to a stored address and removing one count as another. The same one again, and one that comes with the first address, are taken. A change of the present alone is sent also when the order is already made.
  - The answer and `get_my_shipment` repeat it, so the page knows when an older service did not keep it and says so. The order page sends it along with a locker chosen there.
  - The message has up to 300 characters. The day is a wish, from tomorrow up to 60 days, and every text calls it that; days are those of Warsaw, and the day already stored for the order is accepted again.
  - A present on a company order is refused.
- **D12 The other person** is the address of the order as today; no email of the recipient is asked, and no mail goes to them. The page says that the carrier may write or call to the number given.
- **D13 The present and the ERP.** `address_for` answers the present in an optional field; a new SQL function gives address, email and present as of one moment and marks every order as handed out in a new table, under the lock that `set_address` takes, and a locker also as today; the old function stays. The ERP gets the message, the wished day and "no prices in the parcel". For a present the customer's email is not written on the partner made from the recipient's name. The step decides, with the list for a running Odoo, which field the warehouse sees and the customer's documents do not. With `ERP_ANONYMIZE_ON_DELETE` on, `erp` clears the note and the descriptions on the sales orders of the deleted buyer too. What Odoo copied to invoices and pickings, and a locked order, is not reached: the reference says so, and a refused clearing does not keep the partner from being anonymized.
- **D14 Deleted accounts.** `store` removes the texts of extras with the account, `shipping` the present with the address. The names, prices and rates stay, as the rest of the order does.
- **D15 The operator's pages.** Offers in the store's admin; extras with their texts on the order page and in the refund dialog; the present on the shipment page.
- **D16 The shop's pages.** The product page offers the extras of the product with the price and, for a text, a field with the characters left. Two texts make two lines of the cart; the same extras add up. The cart, the checkout, the order, the history and the mails name the extras and their price; a mail never names the text. The live cart gets a key per line and a new version of what the browser keeps; an old cart is read into it. The browser's record of the checkout keeps the text as long as it keeps the order, as the page tells by it whether the cart is still that order; it goes with the record, at the latest when the order is seen paid or over. The comment in `attempt.ts` that the record holds no personal data is corrected. Polish and English. The mockup is corrected to one price rule (per piece) and one rule of return.
- **D17 Closed until the end.** No offer can be switched on until step 10b, which opens the switch: before it the order's sums, refunds, mails and pages would not agree. Tests reach the closed switch directly.

### Sums and comparisons that must count the extras

| Place | Step |
|---|---|
| `store/src/quote.rs`; `cart_rule.rs`, `set_rule.rs`, `promo_rule.rs` (smallest payable amount) | 2 |
| `erp/src/worker.rs` (`sales_lines`) | 3 |
| `store/src/orders.rs` (`total`, `answers`) | 4a |
| `store/src/admin_orders.rs` (lines, list, VAT of the order page), `order_read.rs` (VAT, the sum of the extras) | 4b |
| `store/src/admin_refunds.rs`, `partial_refunds.rs`; `loyalty/src/refunds.rs` | 5 |
| `shipping/src/return_refunds_schema.rs` (`press_refund`), `admin_returns.rs`, `admin_return_page.rs`, `admin_return_open.rs`, `return_mail.rs` | 6 |
| `shipping/src/order_mail_text.rs`: sums, and neighbouring lines of one product are one row only with the same extras | 6 |
| `UILayout/shop/src/live`: `useCartPricing.ts`, `CartPage.tsx`, `quote.ts`, `useCartRows.ts` | 9 |
| `UILayout/shop/src/live`: `checkout/Frame.tsx`, `checkout/attempt.ts` (`sameLines`), `OrderPage.tsx` | 10a |

This list is from a text search; each step looks for more.

### Chosen without the owner

Extras inside a line instead of service products. Price per piece. No discount on extras and no points for them. Engraved pieces come back only when damaged, wrong or not as described. The day is a wish. No extras for companies and subscriptions, and no present on a company order, in the first version.

## Invariants

1. For every order: goods, extras and delivery add up to `total`, in the quote, the order, the event, the ERP order, the mails and the pages.
2. An order without extras and without a present is the same as today in every table, event, mail and ERP order, but for the mark that its address was handed out (D13).
3. No event and no log carries an engraving or a message.
4. What is given back never exceeds what was paid for the pieces it names, extras included.
5. No mail goes to the recipient of a present.
6. New tables, new optional fields and new functions only: no change to merged tables or to the columns of merged functions, nothing dropped. PostgreSQL 14.
7. Extras are offered only when every `store`, `erp`, `loyalty` and `shipping` process runs this release; the admin says so beside the switch.
8. No ERP order leaves without a text that was paid for, while invariant 7 holds.

## Steps

### Step 1 (SWG-1080): The offers and their admin [core-implementer, opus, medium]

D1's note in the old plan, D2 and the first part of D15 in `store`, with the mockup in `UILayout/redesign`; the switch stays closed (D17). New code in files of its own: `modules/store/src/lib.rs` and `api/store/api/src/lib.rs` are at their limit. Tests: an offer without an ERP product, a product of an offer absent from listing, search, cart and checkout, one offer for a category, two operators at once.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-1081): The quote and the product [core-implementer, opus, high]

D1, D3, D4, D5 and D7 for the quote, and the extras in the answer about a product. Every other call that takes cart lines refuses extras: checkout, company quote, approval, subscription. Tests: one product with two texts, a set and a code beside extras, the smallest payable amount, VAT at two rates, each reason, a line without extras unchanged.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-1082): The event and the ERP [core-implementer, opus, high]

D8: the optional fields of the event and of the order's answer, the ERP lines for Odoo and the demo ERP, the sum check, waiting for the text. Tests: an event without extras, with them, the same twice, a free extra with a text, the store away, an answer without the announced text, a deleted buyer, a job of an older `erp`.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4a (SWG-1083): The order [core-implementer, opus, high]

D6: the tables, writing the lines with their extras, the repeat check, the checkout with D7. After steps 2 and 3. Tests: a repeat with the same and with another text, one after the offer was switched off, a line parted by a set, two texts of which a set takes one, a price changed since the quote, no shown total, company, approval and subscription refused.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4b (SWG-1084): The order read and forgotten [core-implementer, opus, medium]

The order's answer with VAT and the sum of the extras, the extras in the event, the operator's order page, and D14 in `store`. After step 4a. Tests: sums on the page and in the answer, an account deleted before and beside a checkout, the event without a text.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-1085): Partial refunds and points [core-implementer, opus, high]

D9 in `store` and `loyalty`. The dialog is also offered on a paid order with extras that has no partial refund yet. After step 4b and SWG-1069. Tests: an ordinary order given back by amount with its delivery, goods only, a wrap given back alone and then its piece, goods and extras, without pieces, a repeat of a caller that does not say the part, several one after another with one failed between, a caller that does not say the part, a mixed order whose provider's part fails and is made after all, points taken back once and for goods only.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 6 (SWG-1086): Returns and mails [core-implementer, opus, medium]

D10 and the rows of the mails in `shipping`. After step 5. Tests: an engraved piece not wanted any more and a faulty one, one beside a plain line, an operator opening the return, the proposed amount and its limit, the mail's rows adding up to the total in both languages.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 7 (SWG-1087): The present [core-implementer, opus, high]

D11, D12 and D14 in `shipping`, and the shipment page. Tests: told with the address, a second address without it, an empty one, another one after the payment, a locker chosen later, a repeat the next morning, a company order, a deleted account.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 8 (SWG-1088): The present in the ERP [core-implementer, opus, medium]

D13 for Odoo and the demo ERP. After steps 3 and 7. Tests: a present, the address and the present changed while they are read, an ordinary order unchanged, a deleted account with clearing on and off, a refused clearing. What only a running Odoo can show goes to the list in the ERP's reference document.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 9 (SWG-1089): The product and the cart [core-implementer, opus, high]

D16 up to the cart in the live shop, with the mockup's corrections. After step 6; nothing shows while the switch is closed. Tests: two texts, the same text twice, an old cart from the browser, an extra switched off since, both languages.

Done when the touched tests and the shop's type check and build pass.

### Step 10a (SWG-1090): The checkout and the order's page [core-implementer, opus, high]

D16 for the checkout, the order, the history and the return form. After step 9. Tests: a second press with the same text goes on with the same order, a repeat after a lost answer with another text, an older `store` that ignores the extras, the return of an engraved piece, both languages.

Done when the touched tests and the shop's type check and build pass.

### Step 10b (SWG-1091): The present on the page, and the switch [core-implementer, opus, medium]

D11 and D12 in the checkout and on the order's page, and D17 opened. After steps 7, 8 and 10a. Tests: a locker refused and chosen later, a change of the present alone, an older `shipping` that does not keep it, both languages. Then the main session walks through the shop and the admin in the browser.

Done when the touched tests, `conformancecheck`, `archcheck` and the shop's type check and build pass.

### Step 11 (SWG-1092): Split proof and goldens [test-author, opus, medium]

An order with an engraving, a wrap and a present in the split, from the quote to the ERP; the shared run of the roadmap's plans.

Done when `splitproof` and the goldens pass in the shared run.
