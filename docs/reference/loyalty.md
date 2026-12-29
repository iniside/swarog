# Loyalty: points for what a person bought

`loyalty` (`modules/loyalty`) will keep the points of the shop's customers. It is to hear of orders, deliveries, refunds and
deleted accounts through events and asks no other module; the shop works the same without it. The plan is
[2026-12-29-0520-loyalty-points-plan.md](../plans/2026-12-29-0520-loyalty-points-plan.md).

**What works now.** The module starts, in the monolith and as `cmd/loyalty-svc`, and answers that points are switched off.
Nothing earns points yet, and it has no settings and no admin page.

| Call, signed in, a guest too | What it answers | Wire method |
|---|---|---|
| `GET /loyalty/mine` | `standing`: how the caller stands, `null` while points are switched off | `loyalty.myPoints` |
| `POST /loyalty/mine/history`, with `cursor` and `limit` | A page of what came and went, newest first; empty while switched off | `loyalty.myHistory` |
| `GET /loyalty/orders/{id}` | `points`: what the order brings; `null` while switched off, until its payment is heard of, for an order that earns nothing, and for one that is not the caller's | `loyalty.orderPoints` |

The fields are described in `api/loyalty/api/src/lib.rs`. An error, a 404 of an older process included, is no answer and never
"switched off" or "no points"; a page then leaves the points out. No dev role but the full one holds the operations yet.

## The split

The fleets of `tools/processctl` run `loyalty-svc` with HTTP on 8114 and its edge on 9031. gateway-svc reaches it at
`LOYALTY_EDGE_ADDR` (default `127.0.0.1:9031`). It dials no other process and reads no variable of its own.

## Data

Schema `loyalty` (`modules/loyalty/src/schema.rs`): `purged_users`, the mark `user.deleted` leaves under the account's
lock. A writer that keeps something for an account takes that lock and checks the mark first.
