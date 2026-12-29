# Gift cards: a means of payment that belongs to an account

`giftcards` (`modules/giftcards`) keeps the gift cards of the shop's customers: the digests of their codes and what is left on
them. A card is a means of payment, not a discount, so the total, the VAT and the lines of an order do not change with
it. `store` requires the module and it does not know `store`. The plan is
[2026-12-29-1000-gift-cards-plan.md](../plans/2026-12-29-1000-gift-cards-plan.md).

**What works now.** A signed-in customer adds a card by its code and reads what is on it and what came and went, once gift cards
are switched on. They are off at the start; an operator switches them on and gives cards away (**The admin**). Once they sell them, a customer buys one for somebody, who gets its code by mail (**Buying**). A card can be put on an unpaid order and pays it whole or in part; a refund of the order, whole or in part, gives the card its part back
([shop.md](shop.md), **A gift card on an order**).

| Call, signed in | What it answers | Wire method |
|---|---|---|
| `GET /giftcards/mine` | `cards`: the caller's cards with what is left on each, `null` while gift cards are switched off; `money_on_cards`: whether any has money on it or held by an order, also while switched off, so that the page can warn before the account is deleted (left out by an older process) | `giftcards.myCards` |
| `POST /giftcards/mine`, with `code` | The card the code gave to the caller, and whether it was new to them | `giftcards.addCard` |
| `POST /giftcards/{id}/history`, with `cursor` and `limit` | A page of what came to a card and went from it, newest first; empty while switched off, and for a card that is not the caller's | `giftcards.cardHistory` |
| `GET /giftcards/selling`, without signing in too | `offer`: the amounts, the limits of a free one and the days, `null` while nothing is sold | `giftcards.selling` |
| `POST /giftcards/purchases`, with `idempotency_key` and `purchase` | The purchase, with the `url` to pay at | `giftcards.buyCard` |
| `GET /giftcards/purchases/{id}` | `purchase`: how it stands, by the provider while it is unpaid; `null` for one that is not the caller's | `giftcards.purchase` |
| `POST /giftcards/purchases/{id}/send`, with `recipient_email` and `sends_left` | `purchase` after a new code was mailed (**Sending again**) | `giftcards.sendAgain` |
| `POST /giftcards/purchases/list`, with `cursor` and `limit` | The caller's purchases, newest first, without those never paid | `giftcards.myPurchases` |

The fields and the words refusals start with are described in `api/giftcards/api/src/lib.rs` and `sales.rs`; amounts are in minor units of the card's
currency. An error, a 404 of an older process included, is no answer and never "switched off" or "no cards"; a page then leaves the
cards out. The dev role `dev-storefront` holds them all: the shop's checkout asks the first two and the account's page `#/account/gift-cards` every one.

## Codes

- A code is 24 random letters and digits that are not mistaken for one another, over 112 bits, written in six groups. Case, spaces and
  dashes do not matter when it is typed. Only its SHA-256 digest is kept, and no code is logged.
- The first account that adds it has the card for good. After that the code opens it for nobody else; the owner may repeat the call.
- Every code that opens nothing has the same answer, also that of a card that is blocked or closed. An account may try 10 wrong ones in
  an hour, counted from the first; until the hour is over no code is looked at. Tries at once are counted one after another, under the account's lock.
- An account with 100 cards that have something left on them adds no more until one is used up. A card made for an account is not refused.
- A guest is refused, and so is an account without an email address, which `accounts` does not tell apart from a guest without one. While it
  does not answer, or does not say who is a guest, no card is added (503) and nothing is counted.

## Buying

A person with a verified email address chooses an amount, the recipient's email and name, a message of up to 200 characters and a day,
today to a year ahead (`modules/giftcards/src/selling.rs`, `sending.rs`; the table in `sales_schema.rs`).

- **Paying.** The purchase is written down first and then `payments` opens its page under the purchase's id ([payments.md](payments.md)). A
  call without an answer is repeated with the same key. A purchase whose page `payments` clearly refuses is deleted, unless another call with
  the key may have opened one (`asking` counts them). An account starts at most 10 purchases in an hour.
- **The card is made by the event `payments.charge_changed` alone**, once however often it is told, also when the page was closed or
  ran out before. It has no code yet. The job asks `payments` about pages that should have ended and marks those purchases not paid.
- **Sending.** At 9:00 in Warsaw on the day, or at once when that has passed, the job makes the code and requests the mail in one transaction. While
  cards are switched off, no process takes mails, the shop's address is not set or the card is blocked, it tries again every five
  minutes; `last_error` of the purchase tells why, and no other card waits for it.
- **What the buyer writes** goes to an address they typed, so it cannot pass for the shop's words (`modules/giftcards/src/buyers_words.rs`). The
  name has at most 60 characters: letters of any language, spaces, hyphens, apostrophes and the full stops of initials. The message has no
  link and no web or email address, by the rule for reviews (`shared/text-links`). It stands last in the mail, after the code and how
  to use it, with a heading, `> ` before each line and a line that says it ends.
- **Sending again.** While nobody has added a sent card, the buyer has it mailed again, also to a corrected address, three times
  (`sends_left` of the purchase). Each mail has a new code and the old one opens nothing. The caller names the `sends_left` it read, so a repeat after
  a lost answer sends nothing more. It is done in one transaction with the mail's request or refused: `not_sent_yet`, `card_added`, `card_stopped`,
  `no_sends_left`, `sent_meanwhile`.
- The buyer sees a purchase as unpaid, waiting, sent, added or taken back, never the code or what is left on the card.
- **A deleted buyer.** The recipients are forgotten. A card that was sent works on. One that was paid and not sent is `stranded`, also when the
  payment comes after the deletion: it is never sent, and the job takes the sale back (below).

### Taking a sale back

`modules/giftcards/src/returning.rs`, with the tables and functions in `returns_schema.rs`.

- **By the operator**, with a reason, on the page of the card (**The sale**, `admin_sale.rs`), before the code is sent or after it, also when
  somebody added the card. Not once an order holds or used money of it, even if that came back, nor after a correction of its balance. **By itself** for a
  `stranded` purchase.
- One transaction blocks the card, takes its value off in the ledger, writes the return down (`sale_returns`) and, when an operator did it, requests a mail
  to the buyer (`telling.rs`): the number of the card and that the money goes back the way it was paid, and nothing about the recipient. When the
  buyer has no verified address, `accounts` does not answer or no process takes mails, the sale is taken back all the same and the operator is told that no mail went. Then the job asks
  `payments.refundCharge` under a key of the attempt until it lands, so a lost answer gives nothing back twice. An event of `payments` only makes
  the job ask at once: what `payments` answers is what holds, also when a refund fails after it was made.
- **Money that went back another way** is not given back again: `payments` says how little is left. While a dispute is open the return waits; after a
  lost one, or a whole refund at the provider, it is done; after a part went back only the rest is given. The return keeps the price that is owed and
  is made only while all of it is back: when a part comes again (a refund fails, a dispute is won), the job asks for that part under the next key.
- **A refund that failed** is shown in the panel **Money to give back** of the page Gift cards, where the operator tries it again under a new key.
- **A dispute** of a sale's payment, and a refund somebody made at the provider, block the card (`payments.charge_reversed`, kept in `sale_reversals`), each time
  one takes the money. A hold that stands is still spent. The page of the card shows the dispute and what orders used, the shop's loss when it is lost.
  After a won one the operator unblocks the card.

## The admin

The page Gift cards of the Shop section (`modules/giftcards/src/admin.rs`, `admin_card.rs`, role operator or admin) has the switch, the
list of the cards by state, found by number, card id or user id, and the form that issues one. Each card has a page with its ledger.

- **The switch.** Switch the cards on only when every `store` process knows them: an older one parks refunds to cards and asks a provider
  for the whole total. Of two operators with the form open the second is told that the setting changed.
- **Selling** (`admin_selling.rs`), off at the start: up to 12 amounts, and a smallest and a largest free amount or neither. Each is
  above 2.00 PLN, the least Stripe charges, and at most 10 000 PLN. Cards are sold only while they are switched on, `GIFTCARDS_SHOP_BASE_URL` is set and
  a process takes the mails.
- **Sales** (`admin_sales.rs`): every card that was paid for, newest first, by how far it got, also those that could not be sent because the buyer's account was deleted.
  Each has its price, buyer, day, what orders used and how its money goes back; `last_error` tells why a due one waits. It names no recipient.
- **Issuing** (`issuing.rs`), at most 10 000 PLN, always with a reason. For an account the card is there at once, and a guest is refused.
  For an email address the code goes in a mail, Polish or English, requested in the transaction that makes the card; the address is not kept
  with the card. It needs `GIFTCARDS_SHOP_BASE_URL`, cards that are on and a process that takes the mails. Otherwise the code is
  shown to the operator once: the portal keeps it for at most five minutes until it is shown. One form makes one card, and a repeat never
  tells the code again; the way out is to block that card and issue another.
- **Block and unblock**, with a reason. A blocked card is held by no new order and added by nobody. A hold that stands is
  still spent or released, and returns still land.
- **A correction** adds a line to the ledger, never below zero, with a reason the owner does not see. It is refused when anything moved on
  the card since the form was opened.
- A closed card cannot be changed. The reasons stay after an account is deleted, so the forms ask for no personal data in them.
- The card's part of an order, and giving it back after a dispute, are on the Orders page of the store ([shop.md](shop.md)).

## Holds

`Holds` (`api/giftcards/api/src/holds.rs`, wire-only, `modules/giftcards/src/holding.rs`) is what `store` calls. `hold` takes an amount off the
card for an order, `release` puts it back, `spend` makes it final and `give_back` returns a part of what was spent. The switch
matters to `hold` alone, and `store` asks about it nowhere else.

- Every call has the caller's key and may be repeated. All callers share one space of keys: `store` uses the random id of its attempt.
- A key has one answer for good. A `release` that comes before its `hold` is remembered, so the late `hold` takes nothing.
- An error, a 404 of an older process included, is no answer.

## A deleted account

`giftcards.user-deleted.v1` leaves the mark. `giftcards.user-deleted-cards.v1` leaves it too, takes what is left off the cards in their
ledgers, closes them and forgets whose they were. `giftcards.user-deleted-purchases.v1` forgets whom the account bought cards for. Later nothing is made for the account or added to it.

## The split

The fleets of `tools/processctl` run `giftcards-svc` with HTTP on 8115 and its edge on 9032. gateway-svc, store-svc and admin-svc reach it at
`GIFTCARDS_EDGE_ADDR` (default `127.0.0.1:9032`). For store-svc it is an optional peer: without it the process stays ready
and sells. giftcards-svc dials accounts-svc at
`ACCOUNTS_EDGE_ADDR` (default `127.0.0.1:9003`), an optional peer too: without it only adding a card, buying one and issuing one to an account are refused. payments-svc at
`PAYMENTS_EDGE_ADDR` (default `127.0.0.1:9029`) is one as well: without it no card is bought, and the money of a sale taken back waits. `GIFTCARDS_SHOP_BASE_URL` is the shop's public address for the link in the mails; a
value that is no http or https address fails the start.

## Data

Schema `giftcards` (`modules/giftcards/src/schema.rs`): `settings` (a JSON value per name; `cards` holds `enabled`, `selling` what is sold), `purchases`, `cards` (made once
per key, with the balance), `movements` (the ledger, only added to; its lines always add up to the balance), `sale_returns`, `sale_reversals` (sales taken back and money that went back by itself), `operator_changes` (who blocked or unblocked a card, or took its sale back, and why),
`wrong_codes` and `purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes that lock and
checks the mark first. `giftcards.add_movement` changes a balance and its ledger together, and a balance below zero is an error.
