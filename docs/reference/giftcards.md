# Gift cards: a means of payment that belongs to an account

`giftcards` (`modules/giftcards`) will keep the gift cards of the shop's customers: their codes, what is left on them and
what orders hold. A card is a means of payment, not a discount, so the total, the VAT and the lines of an order do not change with
it. `store` requires the module and it does not know `store`. The plan is
[2026-12-29-1000-gift-cards-plan.md](../plans/2026-12-29-1000-gift-cards-plan.md).

**What works now.** The module starts, in the monolith and as `cmd/giftcards-svc`, and answers that gift cards are switched off.
No card can be made, `store` asks it nothing yet, and it has no settings and no admin page.

| Call, signed in | What it answers | Wire method |
|---|---|---|
| `GET /giftcards/mine` | `cards`: the caller's cards with what is left on each, `null` while gift cards are switched off | `giftcards.myCards` |
| `POST /giftcards/{id}/history`, with `cursor` and `limit` | A page of what came to a card and went from it, newest first; empty while switched off, and for a card that is not the caller's | `giftcards.cardHistory` |

The fields are described in `api/giftcards/api/src/lib.rs`; amounts are in minor units of the card's currency. An error, a 404 of
an older process included, is no answer and never "switched off" or "no cards"; a page then leaves the cards out. No dev role but
the full one holds the operations yet.

## The split

The fleets of `tools/processctl` run `giftcards-svc` with HTTP on 8115 and its edge on 9032. gateway-svc and store-svc reach it at
`GIFTCARDS_EDGE_ADDR` (default `127.0.0.1:9032`). For store-svc it is an optional peer: without it the process stays ready
and sells. giftcards-svc dials no other process and reads no variable of its own.

## Data

Schema `giftcards` (`modules/giftcards/src/schema.rs`): `purged_users`, the mark `user.deleted` leaves under the account's
lock. A writer that keeps something for an account takes that lock and checks the mark first.
