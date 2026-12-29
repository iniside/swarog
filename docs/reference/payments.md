# Payments: saved methods and charges without the customer

`payments` (`modules/payments`) is for any product of this backend that charges real money: a product will name itself, a
key and a method, and `payments` knows no order, product or subscription. The plan is
[2026-12-29-0110-payments-module-plan.md](../plans/2026-12-29-0110-payments-module-plan.md). The checkout of the shop is not
here: `store` keeps its own providers and secrets ([shop.md](shop.md)).

**What works now.** The module starts, in the monolith and as `cmd/payments-svc`, and answers whether a provider is
armed. The admin page takes the secrets of the providers. The only one this version knows is the pretended one. It can
be armed, and nothing asks it for a saving or a charge yet.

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
`modules/payments/src/pretended.rs` is the whole border on tables of its own (`payments.fake_*`), so an answer lost there is
lost for the module too and only a lookup finds it.

- **Its page**, `/payments/pretended/{saving}`, says in Polish or English that it pretends, asks for no card number and has a
  button per card, one for a refused saving and one to give up. Each sends the person to the return address the saving was
  started with and nowhere else. The page is open for a day.
- **Its cards** behave in one way later:

| Last four | A charge |
|---|---|
| 0001 | is paid |
| 0002 | is declined for lack of funds; until it is cancelled it could still be paid |
| 0003 | needs the customer |
| 0004 | is paid and the answer is lost; a repeat under the same key is answered. A refund or a cancellation of the payment loses its answer too |
| 0005 | never arrives, however often it is sent |
| 0006 | is undecided for half a minute, cannot be cancelled then, and is paid; the next lookup, cancellation or reading of the webhooks settles it |

- **A key** (saving, charge, refund) gets the same answer for 24 hours, a refusal included, and is refused with other contents.
  After that it is forgotten and a repeat makes a second payment, as at Stripe.
- **Refunds** are made at once, never over what is left, and are refused while a dispute is open. A lost dispute takes its part.
- **A removed customer** takes the saved cards and open pages along. Payments stay and can be refunded.
- **Webhooks**: every change is written to `payments.fake_events` with it and is signed as `t=<secs>,v1=<hex>` in the header
  `pretended-signature`, HMAC-SHA256 over `<secs>.<body>` with the webhook secret. Nobody sends or receives them yet. No
  webhook tells that a page expired or that a removed customer ended it.

Disputes, refunds made at the provider and payments paid later are moves of the tests (`pretended_outside.rs`).

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `PAYMENTS_SECRETS_KEK` | none | Base64 key (`openssl rand -base64 32`) the provider secrets are sealed under in `payments.secrets`. Unset, the module starts, logs a warning and no provider can be armed. A blank or malformed value fails startup. A changed value strands the stored secrets. |
| `PAYMENTS_EDGE_ADDR` | `127.0.0.1:9029` | Split only: where gateway-svc and admin-svc reach `payments-svc`. |
| `PAYMENTS_HTTP_ADDR` | none | Split only: the HTTP origin of `payments-svc`, where gateway-svc sends `/payments/pretended`. Blank, the page is a 404. |

The fleets of `tools/processctl` run `payments-svc` with HTTP on 8112 and its edge on 9029. It dials no other process; gateway-svc and
admin-svc dial it.

## Data

Schema `payments` (`modules/payments/src/schema.rs`): `secrets` (all secrets of one provider in one
sealed value, with their account and mode), `settings` (a JSON value per name), both changed by version and with who changed them last, `fake_*`
(what the pretended provider knows, `modules/payments/src/fake_schema.rs`), and `purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes
that lock and checks the mark first.
