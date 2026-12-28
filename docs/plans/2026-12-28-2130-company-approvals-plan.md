# Approval of a company order over the limit
Version: 2

Priority: next
Area: store

## Context

Owner, 2026-12-24: "I możemy zrobić kolejne", roadmap items one after another; the function working in the monolith and the contract borders kept are what matters now. This takes SWG-620. The owner told us to go from one roadmap item to the next without waiting, and did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a buyer whose order for a company is over their limit sends it to the managers instead of being refused. A manager approves it, rejects it or asks for changes. After the approval the buyer places and pays exactly this order as any other.

Excluded: payment on terms (SWG-622), orders sent to the ERP without a payment, invoices (SWG-621), a budget per month, approval of orders under the limit, more than one approval for one order, undoing a decision, notices inside the shop other than the list and its count.

### What exists

- `store` prices a company's cart, tells an order over the limit in the quote and refuses it in the checkout with `company_over_limit`, before anything is stored or held. It asks `companies` for the buyer with the limit and for the role of a person; `companies` never calls `store`.
- An order belongs to the person who made it: only they give the address, pay, cancel and return. No path orders for another person.
- An unpaid order holds its goods for 35 minutes and is then cancelled; a payment that still comes for a cancelled order goes to the operator as today.
- `store` does nothing when an account is deleted. `companies` sends its own mails with quotas and reads contacts from `accounts`; it has no background worker.
- The mockup has the page for managers and buyers, but there an approval places the order on the company's account, without a payment.

## Decisions

- **D0 Only new tables, indexes, functions, events and subscriptions.** The request lives in `store`, because only there it can be used up in the transaction that makes the order. `companies` never becomes something `store` waits for in a circle: `store` calls `companies` as today and tells it by an event.
- **D1 What a request holds.** The company, the buyer, the lines with product, title, quantity and unit price, the delivery method, currency, net and gross total with delivery, the limit of that moment, a note of the buyer, the state, a revision, times, and for a decision who, when and a comment. No address, phone or email: the buyer gives them when ordering, and the page says so. `store` prices the request itself with the rules of the quote; the page sends the lines, the method and the total it showed. A request is refused for everything the checkout would refuse except the limit and the stock: a line off sale, products of two sources, a promo code, a missing or unavailable delivery method, an unknown VAT rate; and a cart within the limit needs none.
- **D2 States.** `waiting`, `changes_wanted`, `approved`, `rejected`, `withdrawn`. A request waits 14 days, an approval is good for 7 days; past that it reads as run out, by its time and without a job. A live order is one that is not cancelled without a payment. An approved request with a live order reads as ordered and never as run out. Open means waiting, changes wanted, or approved, still good and with no live order. The buyer may withdraw a request that is waiting, wants changes or is approved and has no live order, and may send a new revision of one that waits or wants changes, which waits again with new prices. A buyer has at most 10 open requests per company. Only open ones count. A repeated sending with the same key answers the same request; the key with other contents is refused, as in the checkout.
- **D3 Deciding.** A manager of the company, asked from `companies` right before the write, approves, rejects or asks for changes, the last two with a comment. The write locks the request and counts only from `waiting` and at the revision the manager saw; otherwise the answer says that it changed and shows how it stands now. Nobody decides about their own request, also when they have become a manager since.
- **D4 Ordering with an approval.** The quote and the checkout of a company take an optional request id. The checkout asks `companies` as today whether the person may buy, locks the request, and leaves out the limit when the request is approved, still good, of this buyer and company, has the same lines, quantities, method and currency, and neither the net nor the gross total is higher than approved. Everything else stays: prices of now, stock, the shown total. If one of these fails, the order with the request id is refused, also when the cart is within the limit, and the answer says why; without the request id the buyer orders as always (decided in step 2: otherwise a second tab could make another order beside an approval already used). A lower limit since then does not undo an approval. An order made with a request id that fits is always tied to the request, also when it is under the limit. The request id is part of what a key names: the same key with another request id is refused as for another cart.
  One approval has at most one live order: a table ties orders to the request, and a next one is allowed only when the order before is cancelled without a payment. A payment that comes late for a cancelled order goes the way it goes today, to the operator. The order of a known key and the same request id is answered as today, without looking at the state of the request. Withdrawing and the deletion of an account read the state of an order without locking it; the checkout locks products, then the request.
- **D5 Nothing is held while waiting.** Stock and prices are checked again when the buyer orders; the page says so to both sides.
- **D6 Who sees what.** The buyer sees their own requests. Managers and accountants see all requests of the company, accountants without deciding. Everybody else, and somebody whose role ended, gets the one answer for a company that is not there. The buyer sees the decision and its comment; who decided is told as in the orders of the company, by the list of people for those who may see it.
- **D7 Mails.** `store` publishes one event when a request starts to wait and when it is decided, with ids, revision and state only. `companies` listens: it keeps a job per event, reads the addresses outside of the transaction, and sends to every manager with a verified email but the one who asked, or to the buyer, if they are still in the company. The mail names the company, says what happened and links to the page; it carries no note, comment, product or amount. Languages as the other mails, Polish or English by the person. A job that is no longer true (withdrawn, decided, run out or a newer revision) is not told by a second event, so the mail says "see how it stands". Limits: 20 mails of requests a day per company and person, and an hourly limit of the installation of its own, both counted apart from the invitations. At the hourly limit a job waits; at the daily limit of a person that mail is dropped and counted. Without the shop's address in the settings no mail goes out and the request works on its page.
- **D8 Deleted accounts and people who left.** `store` listens to the deletion of an account: it empties the notes and comments the person wrote and withdraws their open requests, with a mark that stops a late write. A buyer who was removed or lost the role cannot order; their open requests stay readable for the managers and run out. Notes and comments are emptied 90 days after a request ended (rejected, withdrawn, run out or ordered), in batches on a schedule `store` already listens to.
- **D9 The page.** Over the limit the last step of the checkout offers "send for approval" with a note in place of the order button. "Requests" in the company's part of the account shows the buyer theirs and managers and accountants all, with a count of the waiting ones for managers. A request opens with its lines, totals, limit, note and what may be done now. From an approved one the buyer goes on to the checkout with exactly these lines; the cart they had is kept and comes back, and a change of the lines drops the approval and says so. The browser's record of the order holds the request id: it resumes only an order of the same request, and paying an approved order takes nothing out of the kept cart. A company without a manager is told to the buyer before sending, as far as the page can know it. Every read that fails, an older service included, says so without hiding the rest. Polish and English.
- **D10 Upgrade order.** An older `store` ignores the request id and refuses the order over the limit, which is safe. The live storefront role gets the new operations when every `companies`, `store` and gateway process and the page run this version.

### Chosen without the owner

The buyer pays after the approval, not the manager and not the company on terms. Nothing is reserved while waiting. A higher price needs a new approval, the same or a lower one does not. 14 days for a request, 7 for an approval. An approval can be used again when the order made with it was cancelled without a payment. Every manager gets the mail. Accountants see the requests. A decision cannot be undone; a manager who approved by mistake has to talk to the buyer.

## Invariants

1. No order over the limit is made without an approval of a manager for this buyer, these lines and at most this total.
2. One approval never has two orders that can both still be paid in time.
3. A request changes the state only from the one and the revision its author saw; two managers never both decide.
4. No answer tells a stranger that a company, a request or a person exists.
5. Orders under the limit, of managers, and of private customers go as today.

## Steps

### Step 1 (SWG-978): Asking for approval in `store` [core-implementer, opus, high]

D0, D1, D2 and D6 for the buyer: tables, asking, own requests by pages and one of them. The dev storefront role and all lists of operations and inputs. Tests: a cart under the limit, each thing the checkout would refuse, another currency, a changed total, the same key twice and with other contents, the cap, run out, a company switched off, a buyer who left.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 1a (SWG-979): New revision, withdrawing and the event [core-implementer, opus, medium]

The rest of D2 and the event of D7 when a request starts to wait, with `audit` as a listener. After step 1. Tests: a new revision against a withdrawal at once, each state, one event per revision and none for a repeated key.

Done when the touched tests, `conformancecheck`, `archcheck`, `requirecheck` and `topiccheck` without its shared golden pass.

### Step 1b (SWG-980): Deciding [core-implementer, opus, high]

D3, the rest of D6, D8 and the event of a decision. After step 1a. Tests: each role, oneself, two managers at once, an old revision, a decision against a withdrawal, a manager removed between the check and the write as far as the calls allow, a deleted account in both orders with a write, a stranger, the emptying after 90 days.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 2 (SWG-981): Ordering with an approval [core-implementer, opus, high]

D4 in the quote and the checkout. After step 1b. Tests: every condition that must fit, two checkouts at once with one approval, a cancelled order and then a new one, a paid one and then a new one, an expired approval, a lower limit since then, a lower and a higher price, a known key also with another request id, an order under the limit that uses the approval up, a checkout without a request id as today.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-982): Mail jobs and texts [core-implementer, opus, medium]

D7 in `companies`: the subscription, the jobs and the texts. After step 1b. Tests: the same event twice, both languages, a company name with characters of a mail header, a deleted account.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 3b (SWG-983): Sending the mails [core-implementer, opus, high]

The worker of D7 with its limits and settings. After step 3. Tests: two workers, no verified manager, the asker as a manager, a buyer who left, `accounts` down and back, each limit, invitations untouched by them, no address of the shop.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 4 (SWG-984): Sending and seeing requests [core-implementer, opus, high]

D9 for the buyer: sending from the checkout, the list and one request, a new revision, withdrawing. After step 1a. Tests: each state, a refused sending, sign-out and change of company, an older service, both languages.

Done when typecheck, `npm test` and both builds pass.

### Step 4a (SWG-985): Ordering an approved request [core-implementer, opus, high]

The rest of D9 for the buyer. After steps 2 and 4. Tests: the kept cart with a product that is also in the request, a pending order of another request with the same lines, a changed cart, a price that went up, an approval used or run out meanwhile, a reload in the middle, sign-out.

Done when typecheck, `npm test` and both builds pass.

### Step 4b (SWG-986): The managers' pages [core-implementer, opus, medium]

D9 for managers and accountants: the list, the count, the decision; the mockup changed to what is built. After steps 1b and 4a. Tests: each decision, a comment missing, somebody else was faster, an accountant, a role lost meanwhile, a failed read, both languages.

Done when typecheck, `npm test` and both builds pass, and a request goes from sending to a paid order in the browser on the local monolith.

### Step 5 (SWG-987): Split proof and goldens [test-author, opus, medium]

A `splitproof` check of asking, deciding and ordering through gateway-svc, the mail over the event from `store-svc` to `companies-svc`, and the goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
