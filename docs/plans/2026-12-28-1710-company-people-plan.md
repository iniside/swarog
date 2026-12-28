# People of a company: roles, invitations and order limits
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-24: "I możemy zrobić kolejne", roadmap items one after another; the function working in the monolith and the contract borders kept are what matters now. This takes the rest of SWG-634. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a company has managers, buyers and accountants. A manager invites people by email, changes their role, sets how much a buyer may spend on one order, and removes them, all in the shop. An order over the limit is refused with the reason. Managers and accountants see the orders of the company.

Excluded: approval of an order over the limit (SWG-620), invoices (SWG-621), payment on terms (SWG-622), the bulk order and the catalogue under /b2b (SWG-623), REGON, payment terms and the account manager, a spending limit per month, companies made by customers.

### What exists

- `companies` owns companies and `buyers`, the accounts that may order for one. The operator writes both in the admin. A deleted account leaves through `companies.purge_user` and a tombstone. The module calls `accounts` only and publishes nothing.
- `store` asks `companies` before a company's quote and checkout whether the user may buy for it. The order keeps the company in `store.order_companies`. Every read of an order is for the person who made it.
- An older process takes every row of `buyers` as "may order", and each start of one writes its own version of the functions again.
- `accounts` answers the contact email of a user with whether it is verified, and finds nobody by email for another module. It sends its own mails as `mail.send_requested` with one-time tokens of which it stores only the digest; `shipping` and `wishes` send the same way.
- `groups` and `authz` are not part of the shop's profile. A group is made by any user and invites by handle; a grant of `authz` would make it a peer of every company checkout. So roles stay in `companies`.
- The mockup has the users page with the three roles, a net limit per order and invitations.

## Decisions

- **D0 Only new tables, indexes, functions and subscriptions.** New rules go into functions with new names, because a restarted older process brings back the old bodies.
- **D1 Three roles, one per person and company.** A row in `buyers` keeps meaning "may order". A manager is a buyer with a row in a new table that hangs on the `buyers` row and goes with it. An accountant stands in a table of their own and never in `buyers`, so no process lets one order. A buyer without any further row is a buyer; that is what everybody added so far is. If an older process adds an accountant as a buyer, the buyer's row counts.
  Every new change of the people of a company happens under a lock of the company, and every one that inserts a person's row in any table, a role change included, also under the lock of the account, always in that order and before the first write. The lock of the company is an advisory one, so it cannot meet the row lock that an older `add_buyer` takes through its foreign key. Under the locks the writer checks again what it relies on: the tombstone of the account and the caller's own role. A new removal or change of role clears the person's rows in both tables; a change of role keeps the name and since when they belong. An account has at most 50 companies in all roles together, a company at most 200 people and open invitations together.
  The deletion of an account has a second subscription. Its function takes only the lock of the account, plants the same tombstone, and deletes the account's rows from every table and its address from used invitations; it can run before or after the first one and again.
  A person has a name inside the company, typed by the manager or the operator, because the display name of an account may say nothing. It is shown only to the people of D3, never put in a mail, and goes with the person's row.
- **D2 What a manager may do.** See the people and the open invitations, invite, change a role, change a person's name in the company, set or take away a buyer's limit, remove a person. Nobody changes or removes themselves, so a manager's change can never leave the company without one, also not when two managers remove each other at once. The operator may do all of this but invite in the admin for anybody, adds existing accounts as today, names the first manager, and sees which companies have none. A company that is switched off answers its people nothing.
- **D3 What the shop asks.** `companies.myCompanies` keeps its meaning: the companies the caller may order for. A new call answers all companies of the caller with the role and the limit. Another lists the people of a company for its managers and accountants: name in the company, display name, role, limit, since when; no email and no other private data. Somebody who is not in the company, and a company that is off or does not exist, get one and the same answer.
- **D4 Invitations.** A manager gives a name, an email address, a role and for a buyer a limit. The invitation is valid 7 days and once; a new one to the same address and company replaces the old one, and it can be withdrawn. Only the digest of its token is stored. The address is stored to show it to the managers and is deleted 30 days after the invitation was used, withdrawn or ran out, on the `user-purge` tick of the scheduler that `wishes` already uses.
  The mail goes out like the mails of `accounts`, written by `companies` in the language the manager uses, Polish or English. It names the company and the role and carries no text the manager typed. The link opens the shop's page with the token in the part of the address that is not sent to a server. The mail with the token stays in the event log and the outbox like those of `accounts`, but longer valid; without the verified email of D4 it opens nothing.
  Accepting needs a signed-in account whose verified contact email is the invited one, upper and lower case alike. Another or an unverified email is refused with a word of its own that does not name the invited address. The sender must still be a manager then, so somebody who was removed leaves no open door. A person who is in the company already keeps their role.
  The manager gets the same answer whether the address has an account or not. Limits on mails: 20 a day per company, 3 a day per address over all companies, and an hourly limit for the whole installation from the settings, as the other senders have. At the limit of an address the manager gets the usual answer, no mail goes out and an open invitation keeps its token, so nobody learns that another company invited it; the other two are told. Without the shop's address in the settings no invitation can be made, and the answer says so.
- **D5 The limit is per order and net**, with the delivery, in a currency; no limit is the default. Only a buyer has one: becoming a manager takes it away. `companies` answers it to `store` as an optional field with the company in `company_for_buyer`; no other answer with a company fills that field, and its text says so. The quote of a company tells an order over the limit as an obstacle with the limit, and the checkout refuses it with a word of its own; the net total is the one of the VAT breakdown, so an unknown VAT rate is told before the limit. An order in another currency than the limit is over it. The order of a known key is answered as today, without asking. Two orders under the limit each are allowed, also when their sum is over it.
- **D6 Orders of the company.** `store` gets two new calls for signed-in customers: the orders of a company by pages, newest first, and one of them. Before it answers, `store` asks `companies` over a new call that no browser reaches whether the user is a manager or an accountant there; no answer is "unavailable". The answer has the number, the time, the state, the maker's user id, the lines, the net, VAT and gross amounts and what was refunded. It has no delivery address, phone, email or payment reference. The existing calls keep answering only the person who made the order, and nobody else can pay, cancel or return it.
  The page shows the maker by the list of people, and somebody who has left as "a former person". A buyer reads in the checkout that managers and accountants of the company see the order.
- **D7 Upgrade order.** An older `store` ignores a limit. So limits are set only when every `companies`, `store`, admin and gateway process and the page run this version, and the admin and the page of this version say so to the operator. The live storefront role gets the new operations then. An older admin removes a person only as a buyer and would leave an accountant's row, so the first manager or accountant too is named only when every `companies` and admin process runs this version.
- **D8 The page.** Whoever is in a company finds "Company" in the account menu: details, their role and limit; for managers the people and invitations with their changes; for managers and accountants the orders. An accountant has no choice of the company in the header, because they do not order. The invitation page says for which company and role it is, leads through sign-in or registration and back, asks a new account to verify its email first, and keeps the token only in the tab until it is used. Texts in Polish and English. In the mockup the invitation text promises no link to set a password, and a person is removed, not deactivated.

### Chosen without the owner

The limit per order and not per month, as in the mockup; an order can be split to get around it. Over the limit the order is refused until approvals exist. Managers order without a limit. Managers and accountants see all orders of the company, buyers only their own, and nobody sees another person's address or phone. The list of people shows no email, which the mockup does. The invited email must be the verified one of the account. 7 days for an invitation, 30 days until its address is deleted. The operator names the first manager. A lawyer should confirm the invitation mail to people who have no account, and what a buyer must be told about who sees their orders.

## Invariants

1. Only a person with a row in `buyers` can order for a company, in every version of every process.
2. A manager's change never leaves a company without a manager; only the operator or the deletion of an account can.
3. Nobody learns from an answer whether an email address has an account, or whether a company they are not in exists.
4. A person who was removed, and an invitation sent by them, gives no access from the next request on; an order already made stays.
5. A customer who buys for no company, and a company without limits, get the prices, refusals and orders of today.

## Steps

### Step 1 (SWG-957): Roles in `companies` [core-implementer, opus, high]

D0, D1 and D3: tables, functions, the purge, the calls "my companies with my role", the people of a company, and the role for another module. The dev storefront role gets the calls. Tests: a buyer from before, each role, an accountant who asks to order, an older `add_buyer`, `purge_user` and removal on the new tables, an older `add_buyer` against a new add at once, both subscriptions of a deleted account in both orders with an add between them, a role change against the deletion, the caps, a stranger, a company switched off.

Done when the `companies`, `companiesapi` and `apikeys` tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 2 (SWG-958): What a manager changes [core-implementer, opus, high]

The writes of D2 with the limit of D5 as stored data and as the optional field of the answers. After step 1. Tests: each change by each role, a name set for a buyer from before, oneself, two managers who remove or demote each other at once, a caller demoted between the check and the write, a limit on a buyer who becomes a manager.

Done when the `companies`, `companiesapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 2b (SWG-959): Roles in the admin [core-implementer, sonnet, medium]

The roles and limits on the page of a company, companies without a manager, the note of D7. After step 2. Tests: the first manager, a changed role, a changed name, a limit that is no amount, removing the last manager, two operators at once.

Done when the `companies` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-960): Making invitations [core-implementer, opus, high]

D4 in `companies` up to the mail: the table, making, listing and withdrawing one, the mail, its limits, and the settings with their places in the fleet, loadgen and conformance. After step 2. Tests: replaced, withdrawn, each role as the sender, the same answer for an address with and without an account, a full company, each limit on mails, no address of the shop, both languages, a company name with characters of a mail header.

Done when the `companies`, `companiesapi` and `apikeys` tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 3b (SWG-961): Accepting invitations [core-implementer, opus, high]

The rest of D4: looking at one, accepting it, and the deletion of addresses. After step 3. Tests: used twice, run out, replaced, withdrawn, a sender who is no manager any more, another email, an unverified one, a person already in the company, a full account and a full company, a company switched off, two acceptances at once, an account deleted meanwhile, the deletion of addresses.

Done when the `companies`, `companiesapi` and `apikeys` tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 4 (SWG-962): The limit in the quote and the checkout [core-implementer, opus, high]

D5 in `store`. After step 2. Tests: a total at the limit and one above it, the delivery that crosses it, another currency, a manager, a `companies` that does not send the field, a limit lowered between quote and checkout, a repeat of an order made before.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-963): The orders of a company [core-implementer, opus, high]

D6 in `store`. After step 1. Tests: each role, a stranger, a person removed since, a company switched off, `companies` not answering and not knowing the call, pages with orders made meanwhile, an order of another company by its id, a private order by its id, a deleted buyer, and that no address, phone, email or payment reference is in the answer.

Done when the `store`, `storeapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 6 (SWG-964): The company page in the shop [core-implementer, opus, high]

The company page of D8 with the people, and the change of the mockup's texts. After step 2. Tests: each role, a change refused because somebody else was faster, sign-out, a reload, an older service without the calls.

Done when typecheck, `npm test` and both builds pass.

### Step 6b (SWG-965): Invitations in the shop [core-implementer, opus, high]

Making, listing and withdrawing invitations on the company page, and the invitation page. After steps 3b and 6. Tests: an invitation without an account, with another and with an unverified email, used and run out, the way through registration and back, sign-out, a reload, each refusal of a mail.

Done when typecheck, `npm test` and both builds pass.

### Step 6c (SWG-966): The limit and the company's orders in the shop [core-implementer, opus, high]

The limit in the cart and the checkout, the list and the page of the company's orders, the sentence for the buyer. After steps 4, 5 and 6b. Tests: under and over the limit, an accountant, a former person, an older service without the calls.

Done when typecheck, `npm test` and both builds pass, and on the local monolith an invitation from the mail outbox, a refused and an accepted order and the accountant's view are followed in the browser.

### Step 7 (SWG-967): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a manager invites, the invited account accepts, orders over and under the limit, and an accountant reads the order. Goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
