# Gift cards: a means of payment that belongs to an account

`giftcards` (`modules/giftcards`) keeps the gift cards of the shop's customers: the digests of their codes and what is left on
them. A card is a means of payment, not a discount, so the total, the VAT and the lines of an order do not change with
it. `store` requires the module and it does not know `store`. The plan is
[2026-12-29-1000-gift-cards-plan.md](../plans/2026-12-29-1000-gift-cards-plan.md).

**What works now.** A signed-in customer adds a card by its code and reads what is on it and what came and went, once gift cards
are switched on. They are off at the start and nothing switches them on yet but a row in the database; nothing but the tests makes a card yet
(`modules/giftcards/src/making.rs`), and there is no admin page. A card can be put on an unpaid order and pays it whole or in part; a refund of the order, whole or in part, gives the card its part back
([shop.md](shop.md), **A gift card on an order**).

| Call, signed in | What it answers | Wire method |
|---|---|---|
| `GET /giftcards/mine` | `cards`: the caller's cards with what is left on each, `null` while gift cards are switched off | `giftcards.myCards` |
| `POST /giftcards/mine`, with `code` | The card the code gave to the caller, and whether it was new to them | `giftcards.addCard` |
| `POST /giftcards/{id}/history`, with `cursor` and `limit` | A page of what came to a card and went from it, newest first; empty while switched off, and for a card that is not the caller's | `giftcards.cardHistory` |

The fields and the words refusals start with are described in `api/giftcards/api/src/lib.rs`; amounts are in minor units of the card's
currency. An error, a 404 of an older process included, is no answer and never "switched off" or "no cards"; a page then leaves the
cards out. No dev role but the full one holds the operations yet.

## Codes

- A code is 24 random letters and digits that are not mistaken for one another, over 112 bits, written in six groups. Case, spaces and
  dashes do not matter when it is typed. Only its SHA-256 digest is kept, and no code is logged.
- The first account that adds it has the card for good. After that the code opens it for nobody else; the owner may repeat the call.
- Every code that opens nothing has the same answer, also that of a card that is blocked or closed. An account may try 10 wrong ones in
  an hour, counted from the first; until the hour is over no code is looked at. Tries at once are counted one after another, under the account's lock.
- An account with 100 cards that have something left on them adds no more until one is used up. A card made for an account is not refused.
- A guest is refused, and so is an account without an email address, which `accounts` does not tell apart from a guest without one. While it
  does not answer, or does not say who is a guest, no card is added (503) and nothing is counted.

## Holds

`Holds` (`api/giftcards/api/src/holds.rs`, wire-only, `modules/giftcards/src/holding.rs`) is what `store` calls. `hold` takes an amount off the
card for an order, `release` puts it back, `spend` makes it final and `give_back` returns a part of what was spent. The switch
matters to `hold` alone, and `store` asks about it nowhere else.

- Every call has the caller's key and may be repeated. All callers share one space of keys: `store` uses the random id of its attempt.
- A key has one answer for good. A `release` that comes before its `hold` is remembered, so the late `hold` takes nothing.
- An error, a 404 of an older process included, is no answer.

## A deleted account

`giftcards.user-deleted.v1` leaves the mark. `giftcards.user-deleted-cards.v1` leaves it too, takes what is left off the cards in their
ledgers, closes them and forgets whose they were. Later nothing is made for the account or added to it.

## The split

The fleets of `tools/processctl` run `giftcards-svc` with HTTP on 8115 and its edge on 9032. gateway-svc and store-svc reach it at
`GIFTCARDS_EDGE_ADDR` (default `127.0.0.1:9032`). For store-svc it is an optional peer: without it the process stays ready
and sells. giftcards-svc dials accounts-svc at
`ACCOUNTS_EDGE_ADDR` (default `127.0.0.1:9003`), an optional peer too: without it only adding a card is refused.

## Data

Schema `giftcards` (`modules/giftcards/src/schema.rs`): `settings` (a JSON value per name; `cards` holds `enabled`), `cards` (made once
per key, with the balance), `movements` (the ledger, only added to; its lines always add up to the balance), `wrong_codes` and
`purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes that lock and
checks the mark first. `giftcards.add_movement` changes a balance and its ledger together, and a balance below zero is an error.
