# Payments: saved methods and charges without the customer

`payments` (`modules/payments`) is for any product of this backend that charges real money: a product will name itself, a
key and a method, and `payments` knows no order, product or subscription. The plan is
[2026-12-29-0110-payments-module-plan.md](../plans/2026-12-29-0110-payments-module-plan.md). The checkout of the shop is not
here: `store` keeps its own providers and secrets ([shop.md](shop.md)).

**What works now.** The module starts, in the monolith and as `cmd/payments-svc`, and answers whether a provider is
armed. The admin page takes the secrets of the providers. The only one this version knows is the pretended one, which
it cannot use yet, so nothing is ever armed and nothing can be saved or charged.

| Call | What it answers | Wire method |
|---|---|---|
| `GET /payments/provider`, without a sign-in | `armed`: whether a provider is chosen for new payment methods and can be used. An error, a 404 of an older process included, is no answer and never "not armed" | `payments.providerStatus` |

Another module asks the same through `paymentsapi::Providers`. No dev role but the full one holds the operation yet.

## Providers

Every provider is reached through one border, `PaymentProvider` (`modules/payments/src/border.rs`), and has its place in
`modules/payments/src/registry.rs`. The page **Economy → Charging providers** (role admin to save) has:

- **New payment methods**: the provider they are saved at, or none. Only an armed one can be chosen; methods saved
  earlier stay with theirs.
- One panel per provider with its write-only secrets. A provider is armed when all its secrets are stored, they open
  under `PAYMENTS_SECRETS_KEK` and this version can use it. Secrets are read again for every question, so a change
  counts at once in every process.

The store keeps its own providers and secrets, so a Stripe key both use is entered in both places.

**Account and mode.** The provider tells whose key it is, and its account and mode (test or live) are sealed in one value
with the secrets. Nothing is sent or looked up under another account or mode than it was kept with. A key of another account or
mode needs all secrets entered again and replaces the old account, so it is refused while something is still open under
the old one: `OPEN_ELSEWHERE_SQL` in `modules/payments/src/secrets.rs` answers that. Nothing can be open yet. Methods saved
under the old account cannot be used until a key of it is entered again; the page says so before the change.

**Secrets that do not open**, after the key was changed or when this version cannot read them, are all asked for again
and the page says why.

**The pretended provider** (`fake`) takes no money, and its panel, its name in the choice and the messages say so.

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `PAYMENTS_SECRETS_KEK` | none | Base64 key (`openssl rand -base64 32`) the provider secrets are sealed under in `payments.secrets`. Unset, the module starts, logs a warning and no provider can be armed. A blank or malformed value fails startup. A changed value strands the stored secrets. |
| `PAYMENTS_EDGE_ADDR` | `127.0.0.1:9029` | Split only: where gateway-svc and admin-svc reach `payments-svc`. |

The fleets of `tools/processctl` run `payments-svc` with HTTP on 8112 and its edge on 9029. It dials no other process; gateway-svc and
admin-svc dial it.

## Data

Schema `payments` (`modules/payments/src/schema.rs`): `secrets` (all secrets of one provider in one
sealed value, with their account and mode), `settings` (a JSON value per name), both changed by version and with who changed them last, and
`purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes
that lock and checks the mark first.
