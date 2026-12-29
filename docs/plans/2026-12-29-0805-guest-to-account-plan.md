# Shop: a guest becomes an account
Version: 1

Priority: next
Area: store

## Context

SWG-1043. A guest of the shop who bought something and then registers gets a new user today: the order, its returns and the loyalty points stay with a guest whom nobody can reach again. The owner, 2026-12-28: finish the roadmap items one after another, the shop is a showcase to sell the shop itself. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a signed-in guest registers with email and password and stays the same user, with orders, returns, points, reviews and wish list. The order page offers it. Who has an account already is told honestly what signing in does not bring along.

Excluded: merging two accounts; Google or another provider for a guest; changing the email of an order that was made; renaming the handle of the guest.

### What exists

- A guest is a user with an identity `guest`; the shop's route drops the device secret, so only the cookie holds the guest (`modules/accounts/src/web/shop.rs`).
- `accounts.link` adds an identity to the same user and tells `user.promoted` once, but `password` is not a provider it takes.
- `/accounts/session/register` pays no attention to who calls and always makes a user; a taken email is a 409 that says so.
- Orders, shipments, returns, points, reviews, alerts and companies hang on the user id; no module keeps "is a guest", it is worked out when asked.
- The live page's wish list and the pages of the account notice a new person by the user id only. The mockup has the flow already ("Keep this order in an account").

## Decisions

- **D1 A route of its own**, `POST /accounts/session/guest/register`, for a signed-in guest with email, password and language, and no name. The register of today stays as it is. The page picks the route only after a refresh said who is there: while the session cannot be reached neither route is sent, and the old route is taken only after a 401 on the refresh, under the same lock of the browser. Open registration and the limits per address of the network hold for it as for the register.
- **D2 One transaction**, locks in this order: the user's advisory lock as in `link_identity`, the client row, the user row, the identities. "Only a guest" and "not suspended" are read after both locks of the user. The identity `password` with its hash comes in; every identity `guest` goes, so nobody with an old secret can sign in; the personal access tokens are revoked; all sessions end and a new one is made. The profile takes the email of the sign-in and the language; first name, last name, phone and the handle are not touched, and the form does not show the public name. The address stays confirmed when it equals the confirmed contact email. `user.promoted` is told once, with `to_provider` `password`, through the same function as the link's. A guest sign-in never makes a user and answers 401 when its identity is gone. The mail to confirm the address goes out as after a register, and only when the address is not confirmed.
- **D3 A taken email** rolls everything back and answers as the register does today; the guest stays as they were, with their session. It tells nobody more than the register tells.
- **D4 Signing in instead.** A guest may sign in to an account they have. The page says before it that orders, unpaid ones too, returns, points, reviews and product alerts of this visit do not move there and that mails about the order still go to its address, and asks for a yes. The cart and the wish list go along as today.
- **D5 A lost answer.** The page never signs a guest out because an answer was lost. It asks for its session: still a guest means nothing happened and it can be tried again; no longer a guest means it went through and is shown so; a dead session means it probably went through, and the page offers signing in with that email.
- **D6 The same user id.** The session of the page carries a mark that changes when a guest becomes an account, also in the other tabs, and everything that reads by person reads again: the wish list, the menu, the order, the points.
- **D7 The offer.** The order page of a guest offers the account and says what stays: the order, returns, points. The email filled in is the one typed in this browser for this order: the page keeps it with its note of the order, for that user only, until the guest registers or signs out; without it the field is empty, and no contract answers it. `/register` works for a signed-in guest the same way. Signing out as a guest is warned of when the guest's list of orders is not empty or cannot be read. Texts in two languages; the mockup says that this browser's visit brings the order along, not the email.
- **D8 Mails** already sent say that the order opens only in the browser that ordered; after the registering it opens after signing in: the sentence is worded so that both hold.

### Chosen without the owner

A route of its own. Nothing is moved into an account that exists. The account works before the address is confirmed, as today: with a mistyped address its owner can reset the password and then read the earlier order with its delivery address too.

## Invariants

1. Registering as a guest never makes a second user, and never loses the guest when it fails.
2. After it no older session, cookie, device secret or personal access token of the guest signs in; old access tokens end at the gateway's next pull, as after a change of password. Until that pull an old access token can still act, also link a login or create a personal access token: a known limit, shared with the change of password.
3. `user.promoted` is told once per user.
4. An address that is not confirmed gives nothing more than today.

## Steps

### Step 1 (SWG-1044): The route in accounts [core-implementer, opus, high]

D1 to D3. Tests: the same user id and one event; old tokens, cookie and device secret dead; a taken email leaves the guest whole; two at once; against link, a deletion and a change of password; a guest sign-in at the same moment; personal access tokens; not a guest; suspended; registration closed; address confirmed before; the mail and the text in the inbox for `password`; the route through the gateway.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-1045): Registering as a guest in the shop [core-implementer, opus, high]

The call, the choice of the route (D1), D5, D6 and `/register`. Tests: a taken email, a lost answer in its three outcomes, a session that cannot be reached, two tabs, the wish list, an older server, both languages.

Done when typecheck, `npm test` and both builds pass.

### Step 2b (SWG-1046): The offer at the order [core-implementer, opus, medium]

D7 with the warning at signing out and the mockup. After step 2. Tests: the email kept and gone, another person, orders that cannot be read, points on and off, both languages.

Done when typecheck, `npm test` and both builds pass, and in the browser on the local monolith a guest's order and points are there after registering and after signing in again.

### Step 2a (SWG-1047): Signing in instead, mails [core-implementer, opus, medium]

D4 and D8 with the docs. Tests: the warning and the yes, cart and wish list, the texts of the mails in both languages.

Done when the touched tests, typecheck and `npm test` pass.

### Step 3 (SWG-1048): Split proof [test-author, opus, medium]

A `splitproof` check beside the sign-up of today: a guest's order can be read after registering through gateway-svc. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
