# Wishlist and product alerts in the shop
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-23: "jak skonczysz ten plan, to mozesz odrazu przejsc do kolejnego i zaczac go wdrazac". This is the next open part of the shop roadmap: SWG-608, SWG-609 and their part of SWG-610.

Outcome: a customer keeps a list of products that follows them between devices, and gets one mail when a product they wait for can be bought again or gets cheaper.

Excluded: the drop waitlist of the mockup (nothing behind it), shared lists, alerts in the app's inbox, news and offers by mail, other products suggested in an alert.

### What exists

- The mockup keeps the list in the browser and shows alerts per variant (stock) and per family (price); the live app has neither.
- `store.checkProducts` answers for up to 50 products at once: whether each can be bought and its price now. Holds that run out and sale windows change both without any write in `store`.
- `accounts` keeps a contact email with its verification and the language; guests can verify one too. Only the owner can read them.
- `shipping` sends order mails by jobs with a lease and an hourly limit. Its code cannot be imported.
- Guest accounts are never merged into a new account, and signing in ends the guest's session.

## Decisions

- **D1 One new module `wishes`** for the list and the alerts, with its own process, tables, admin page and user purge. It requires `store` and `accounts`; nothing requires it. Both parts share products per user, caps, import and purge.
- **D2 The list holds families, kept by product id**, since a product can change family. Two products of one family are one wish. At most 100. A product that is off sale stays in the list as "not available now".
- **D3 A visitor's list stays in the browser** until there is a session; no guest account is made for a heart. After sign-in or registration the page sends its copy to a call that only adds, so a repeat changes nothing, and clears it once the server
  confirmed. What does not fit the cap stays in the browser and the page says so. A guest counts as a visitor: the browser copy stays and is handed over and cleared only in a session with a real account.
  A guest's alerts stay with the guest and are stopped by the link.
- **D4 A stock alert is per variant, a price alert per variant with an optional target.** Without a target any drop below the price at the time of asking counts. At most 50 open alerts per user. An alert ends with its mail. A stock
  alert can be asked for only while the variant cannot be bought.
- **D5 The module asks, `store` does not tell.** A worker reads the watched products from `store` in batches every few minutes. An event per write would miss holds and sale windows. Only products with open alerts are read, each once however many wait. They are claimed under a lease
  in the database, longest unread first, with a fixed number of calls per pass. A product counts as back when a second read, a set interval after the first, can sell it too: that filters out a piece free only for a moment; a lapsed checkout does cause a
  mail. An alert ends after a set time (a setting, 12 months). An unavailable `store` or an unknown product is no answer and changes nothing.
- **D6 Mail goes only to a verified contact email**, read from `accounts` at the moment of sending by a wire-only call that returns the address, its verified state and the language. Without one the page asks the customer to verify first; an
  address verified later is enough. The address is not stored here. A deleted, suspended or agent account is an explicit answer without an address; any error,
  `NotFound` of an older process included, means try again.
- **D7 One mail per alert.** Jobs with a lease and their own hourly limit, so alerts never slow order mails. Oldest first; right before sending the product is read again, and when it is gone or dear again the alert goes on waiting. The mail is keyed by the alert, so
  a repeat is dropped by `mail`; asking again after a mail is a new alert with a new key. An alert that cannot go now is put off with a growing pause and does not count toward the limit. Without the shop's public address, a setting, no alert can be asked for
  or sent.
- **D8 The mail says only what is true**: the product, its price now, "while stock lasts", a link to it and a link to stop. No old price and no percentage until a lawyer has answered.
- **D9 Stopping works without signing in**: a random token, kept as a digest, opens a page whose button stops all open alerts of that user. It outlives the alert it came with, for a stated time. The token travels in the URL
  fragment, as in the other mail links, and never in a log. Opening the link alone changes nothing.
- **D10 A deleted user's list, alerts and jobs go**, by the same tombstone and sweep other modules use.
- **D11 The operator sees numbers and switches**: open alerts per product, sent mails, and a setting that turns the mails off. No list of who waits for what.

### Chosen without the owner

A new module instead of adding to `store`; asking `store` instead of an event; guests may have alerts after verifying an address; an alert ends after one mail; 100 wishes, 50 alerts, 100 alert mails an hour, all settings but the first two. Questions for a lawyer before real sales:
whether such a mail needs a separate consent and its proof, whether a price mail must show the lowest price of 30 days, how long alerts are kept.

## Invariants

1. One alert sends at most one mail that `mail` accepts, whatever is repeated or restarted.
2. No mail is handed to `mail` unless the address was verified at the read just before, nor once a stop or the user's tombstone has committed. The hand-over and closing the alert are one transaction under the user's lock.
3. Nobody can see or change another user's list or alerts; a stop link reaches only its own user's alerts and shows no address.
4. Importing a list never removes anything.

## Steps

### Step 1 (SWG-847): Products by many ids, contact by user [core-implementer, opus, medium]

A read in `store` of the cards of up to 50 products with their families, for the list page, and the wire-only call of D6 in `accounts`. Tests: off sale, retired and unknown products, an unverified and a changed address, a deleted user, the call out of the gateway's reach.

Done when the `store`, `storeapi` and `accounts` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-848): The wishes module and its process [core-implementer, opus, high]

D1 with contracts, the tables of the list, one read ("my list") and every place a new service is listed, after the `add-game-module` skill, the storefront role included. After step 1. `docs/reference/shop.md` states the order of an upgrade: `store` and `accounts`, then `wishes`, then the gateways, then live roles, then the page.

Done when the module's, the `apikeys` and the changed tools' tests, `checkmodules`, `requirecheck`, `topiccheck`, `conformancecheck` and `archcheck` pass and the monolith and `wishes-svc` start.

### Step 3 (SWG-849): Keeping a list [core-implementer, opus, medium]

D2, D3 and D10 for the list: add, remove, import. After step 2. Tests: two devices at one moment, an import twice, above the cap, a family with two wished variants, a user deleted during an import.

Done when the `wishes` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-850): The list in the live shop [core-implementer, sonnet, medium]

Hearts on the product page and in listings, the list page, the copy in the browser and its handing over. After step 3. Tests: a visitor who checks out as a guest and then registers keeps the list.

Done when typecheck, `npm test` and both builds pass.

### Step 5 (SWG-851): Asking for an alert [core-implementer, opus, medium]

D4, D9 and D10 for alerts: their tables, ask, list, stop, stop by link; it reads the shop's address setting and refuses without it. After step 3. Tests: the same alert twice, asked again after its mail, the token of an ended alert, above the cap, a target above the price, a wrong, old and foreign token, a user deleted.

Done when the `wishes` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 6 (SWG-852): Noticing [core-implementer, opus, high]

D5. After step 5. Tests: a hold that comes and goes, `store` away in the middle, two workers at once, more products than one pass takes, a changed currency, an alert past its time.

Done when the `wishes` tests, `conformancecheck` and `archcheck` pass.

### Step 6b (SWG-853): Sending [core-implementer, opus, high]

D6 to D8, with its settings in every place that lists `SHIPPING_SHOP_*`. After step 6. Tests: a crash before and after handing the mail over, an address that lost its verification, many alerts for one piece, the hourly limit, an alert stopped while its job waits, users without an address at the head of the queue.

Done when the `wishes` tests, `topiccheck`, `conformancecheck` and `archcheck` pass.

### Step 6c (SWG-854): Alerts in the admin [core-implementer, sonnet, medium]

D11 and the connection to `admin-svc`. After step 6b.

Done when the `wishes` tests, `conformancecheck` and `archcheck` pass.

### Step 7 (SWG-855): Alerts in the live shop [core-implementer, sonnet, medium]

The buttons on the product page, the alerts page, the way to verify an address, the stop page; the mockup's texts follow D8. After steps 4 and 6b.

Done when typecheck, `npm test` and both builds pass, and a wish and an alert are followed to the mail in the browser on the local monolith.

### Step 8 (SWG-856): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a customer's list and a guest's alert, stock that returns, one mail, a second user sees nothing. Goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
