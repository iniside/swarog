# Payments: saved methods and charges without the customer

`payments` (`modules/payments`) is for any product of this backend that charges real money: a product will name itself, a
key and a method, and `payments` knows no order, product or subscription. The plan is
[2026-12-29-0110-payments-module-plan.md](../plans/2026-12-29-0110-payments-module-plan.md). The checkout of the shop is not
here: `store` keeps its own providers and secrets ([shop.md](shop.md)).

**What works now.** The module starts, in the monolith and as `cmd/payments-svc`, and answers whether a provider is
armed. The admin page takes the secrets of the providers, and their webhooks are received. The only one this version
knows is the pretended one. It can be armed, and nothing asks it for a saving or a charge yet.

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
  `pretended-signature`, HMAC-SHA256 over `<secs>.<body>` with the webhook secret. While it is armed, the job of the
  module hands them to the same reading place as the route, within 5 s, and again until they are taken
  (`modules/payments/src/fake_sender.rs`). No webhook tells that a page expired or that a removed customer ended it.
- **What it forgets**, once an hour: keys older than a day, webhooks 90 days after they were taken, and savings older than a day
  that no webhook and no waiting fact speaks of.

Disputes, refunds made at the provider and payments paid later are moves of the tests (`pretended_outside.rs`).

## Webhooks

A provider posts to `/payments/webhooks/{provider}`, a route without a key or a user, at most 256 KiB long
(`modules/payments/src/webhooks.rs`). In the split it goes through gateway-svc. The signature is checked with the secrets
stored now, then the webhook is read; its body is never kept.

| Answer | When |
|---|---|
| 200 | The event was kept, now or before; or it tells nothing of what this module holds |
| 400 | A wrong signature, or a body that cannot be read |
| 404 | A provider this version does not know |
| 413 | The body is too long |
| 503 | The provider is not armed, or it is not clear whose payment it is: the provider sends it again |

**Whose payment.** A charge held here, by its id in the mark or by the provider's reference, is ours (`HELD_CHARGE_SQL`; no charge is held
yet). Otherwise the mark decides. A charge brings its own; for a refund or a dispute the provider is asked
about the payment once, for at most 5 s. Without the mark the event is received and not kept. The same with the mark of a charge that is not held here,
which is also logged: another installation may use the account. No clear answer gives 503. Events about a saving or a
removed method are always kept.

**Facts.** What an event told is kept in `payments.webhook_facts` once per event, with its account and mode, for 90 days
(`modules/payments/src/facts.rs`). A job gives each fact to `Taking::take_on`, the one place where a part of the module
takes it; its effect and the end of the fact are committed together. A fact nobody takes is given again after a pause that
doubles from 1 s to an hour, `waits_for` says why, and after 90 days it is deleted with a line in the log. No part takes one yet. A fact
tells the state at the time of its event; where it disagrees with what is kept, a lookup at the provider decides, made by
the job of the thing it speaks of.

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `PAYMENTS_SECRETS_KEK` | none | Base64 key (`openssl rand -base64 32`) the provider secrets are sealed under in `payments.secrets`. Unset, the module starts, logs a warning and no provider can be armed. A blank or malformed value fails startup. A changed value strands the stored secrets. |
| `PAYMENTS_EDGE_ADDR` | `127.0.0.1:9029` | Split only: where gateway-svc and admin-svc reach `payments-svc`. |
| `PAYMENTS_HTTP_ADDR` | none | Split only: the HTTP origin of `payments-svc`, where gateway-svc sends `/payments/webhooks` and `/payments/pretended`. Blank, both are a 404. |

The fleets of `tools/processctl` run `payments-svc` with HTTP on 8112 and its edge on 9029. It dials no other process; gateway-svc and
admin-svc dial it.

## Data

Schema `payments` (`modules/payments/src/schema.rs`): `secrets` (all secrets of one provider in one
sealed value, with their account and mode), `settings` (a JSON value per name), both changed by version and with who changed them last,
`webhook_facts` (see **Webhooks**), `fake_*` (what the pretended provider knows, `modules/payments/src/fake_schema.rs`), and
`purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes
that lock and checks the mark first.
