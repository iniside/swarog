# Payments: saved methods and charges without the customer

`payments` (`modules/payments`) is for any product of this backend that charges real money: a product will name itself, a
key and a method, and `payments` knows no order, product or subscription. The plan is
[2026-12-29-0110-payments-module-plan.md](../plans/2026-12-29-0110-payments-module-plan.md). The checkout of the shop is not
here: `store` keeps its own providers and secrets ([shop.md](shop.md)).

**What works now.** The module starts, in the monolith and as `cmd/payments-svc`, and answers that no provider is armed. No
provider is built in, nothing can be saved or charged, and it has no admin page.

| Call | What it answers | Wire method |
|---|---|---|
| `GET /payments/provider`, without a sign-in | `armed`: whether a provider is set up. An error, a 404 of an older process included, is no answer and never "not armed" | `payments.providerStatus` |

Another module asks the same through `paymentsapi::Providers`. No dev role but the full one holds the operation yet.

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `PAYMENTS_SECRETS_KEK` | none | Base64 key (`openssl rand -base64 32`) the provider secrets are sealed under in `payments.secrets`. Unset, the module starts, logs a warning and no provider can be armed. A blank or malformed value fails startup. A changed value strands the stored secrets. |
| `PAYMENTS_EDGE_ADDR` | `127.0.0.1:9029` | Split only: where gateway-svc reaches `payments-svc`. |

The fleets of `tools/processctl` run `payments-svc` with HTTP on 8112 and its edge on 9029. It dials no other process.

## Data

Schema `payments` (`modules/payments/src/schema.rs`): `secrets` (all secrets of one provider in one
sealed value), `settings` (a JSON value per name), both changed by version and with who changed them last, and
`purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes
that lock and checks the mark first.
