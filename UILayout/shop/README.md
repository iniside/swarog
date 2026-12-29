# KOVAN demo shop

A working mockup of a shop built on Swarog. KOVAN is a made-up Polish forge that sells hand-forged
kitchen knives, pans, axes and fire tools. **Nothing is sold and no money moves**: every screen runs on
mock data behind one typed API layer (`src/api/`).

The app is built only from the KOVAN design system in `../shop-design-system/` (tokens, skins,
components, 3D viewer). Nothing from the design system is copied into this folder.

## Run it

Needs Node 24 or newer.

```bash
cd UILayout/shop
npm install
npm run dev        # development server
npm run build      # production build into dist/ (relative paths: open dist/index.html from any static server)
npm run typecheck  # TypeScript, strict
npm test           # token checks and the "no raw styles in app code" check
npm run tokens     # regenerate ../shop-design-system/tokens.css and theme.generated.css from tokens.json + skins/*.json
```

The repository also serves the built app: start the `admin-mockups` preview (a static server on
`UILayout/`) and open `http://localhost:8765/shop/dist/index.html`.

Routes are hash routes (`index.html#/cart`). Inside an iframe the app switches to an in-memory router,
so it can be embedded without touching the host page's address.

## The live build

A second build of this folder shows the real catalogue of a Swarog server: one card per product family with the lowest
price among its variants in stock, and a page that picks a variant by its axes, with price, stock and VAT rate, whose address names the chosen
variant; nothing from the mock data. Cards and pages show the store's pictures, with the neutral shape where there
is none or it cannot be loaded, and a product's own 3D model on request (`three` loads with it). It is a different entry (`live.html`, `src/live/`), chosen at
build time; if its config or the server fails it shows an error with a retry, never mock data.

```bash
npm run build:live   # writes dist-live/
npm run dev:live     # development server; the server's routes are proxied to GATEWAY_URL (default http://127.0.0.1:8080)
```

To serve the build, start the monolith with `SHOP_APP_DIR` set to the absolute path of `dist-live/` and
`SHOP_APP_API_KEY=dev-key-storefront`, then open `http://127.0.0.1:8080/kovan/`. The dev server answers
`/config.json` itself from `SHOP_APP_API_KEY` (default: the dev key).

Sign-in and registration (`src/live/account/`) use the server's shop session routes
(`docs/reference/accounts-oidc.md`); a server without them shows no sign-in link. A signed-in customer has pages for
their orders, the profile, saved addresses, sessions, the password and deleting the account; `/goodbye` follows a deletion.
A signed-in guest who registers at `/register` keeps their user (`session.register`); every tab reads again what it shows by person. The page of a guest's order
offers it (`src/live/GuestOffer.tsx`), with the email typed for that order (`checkout/orderEmail.ts`, in this browser until the guest registers or signs out), and
signing out as a guest with orders, or when they cannot be read, is asked about first. A guest may sign in at `/signin` to an account they have
(`session.login`): `src/live/account/GuestQuestion.tsx` first says what stays behind, unless they have neither an order nor an alert, which is read again before the sign-in is sent. `/forgot`
asks for a password reset; `/reset` and `/verify` are where the mailed links lead, and take the token out of the address
before anything else runs.

Hearts on the listing and the product page put a product on a list, shown at `/wishlist` (`src/live/wishes.ts`,
`src/live/WishlistPage.tsx`; `docs/reference/shop.md`, **The list of wishes**). The product page asks for a stock or price
alert (`src/live/ProductAlerts.tsx`), `/account/alerts` lists them and `/stop-alerts` is the page of a mail's stop link
(**Product alerts** there).

The live listing keeps its filters, sort and query in the address (`src/live/question.ts`); `store` answers them, so
nothing is filtered in the browser.

The live cart (`src/live/cart.ts`) lives in the browser's local storage, shared between tabs, and holds one currency and
one source. The cart page asks `store` for the price and stock of its products (`POST /store/products/check`) and shows
the server's; the storefront key needs `store.checkProducts`. A broken stored value is an empty cart.

Extras such as an engraving (`src/live/ExtrasPicker.tsx`, `src/live/CartExtras.tsx`) belong to a line and cost their price for every piece. The product with its extras
and their texts tells the lines apart (`lineKey`), so two texts are two lines, which share the product's stock. The quote prices them beside the products; one it refuses,
or passes over as an older store does, stops the order until it is taken off. A company is offered none. What the customer wrote is kept in the cart and in the record of
the order being placed, and goes into no address and no log.

The cart keeps a promo code beside its lines. Every number with a code comes from `POST /store/cart/quote` (`src/live/quote.ts`,
`src/live/useCartPricing.ts`; the key needs `store.quoteCart`), or from the unpaid order this browser placed for the same cart,
which is gone on with at its own numbers. A code that does not count stops the order until it is taken off, and only a press
cancels an earlier order that holds it. The code leaves the cart when an order with it is paid. Where the quote answers 404 or
403 there is no code field and nothing is sent with a code.

A refused operation answers plain text, mostly `word: words`, and a session route JSON with `err`; `src/live/refusal.ts` reads both. The words only tell refusals apart: the customer
reads the page's own text for a word it knows and a general one for any other.

A signed-in customer who may buy for a company (`GET /companies/mine`) chooses "for me" or the company in the header (`src/live/company.ts`,
`src/live/CompanyParts.tsx`); nobody else sees the choice. The browser keeps the two ids only and forgets them at sign-out, and a company that is gone gives way to
"for me" with a notice. For a company the product page, the cart, the checkout and the order show the net amounts first, all of them from `store`
(`src/live/companyPrices.ts`): the page counts no VAT, sets and codes do not apply, and without the company's prices it shows none and takes no order. The listing and the
wishlist keep the public prices and say so. An unpaid order belongs to the choice it was made with, and an order the shop made without the chosen company is told and not paid.
An order over the buyer's limit is told in the cart and on the review page with the limit, the net amount and what the buyer can do; a checkout refused because the
limit was lowered meanwhile says the same. In place of the payment the review page then offers to send the order to the managers with a note (`src/live/checkout/AskApproval.tsx`,
`src/live/approvals.ts`); the note stays in the page only and the cart stays as it is. "Requests for approval" (`src/live/account/RequestsPage.tsx`, `/account/company/requests`) lists the buyer's own for
the chosen company, and `/account/company/<company>/requests/<id>` (`src/live/account/RequestPage.tsx`) shows one with its state, the manager's answer, a withdrawal and a new
version (`src/live/account/RequestEditor.tsx`: other quantities, fewer products, another note; the delivery stays). "Order and pay it" on an approved one leads into the checkout at `/checkout/request/<company>/<id>` (`src/live/checkout/RequestCheckout.tsx`, `src/live/requestOrder.ts`) with the products and the delivery of the request; the stored cart is neither read nor written there, and a changed product, quantity or delivery drops the approval with a notice. A cancelled or unpaid order that has run out leads back to its request.
Managers and accountants see everybody's requests: `/account/company/<company>/requests` (`src/live/account/CompanyRequests.tsx`), first those that wait, all with `?show=all`; for a manager "Requests for approval"
shows the same list for the chosen company. The page of the company leads there and tells a manager how many wait; nothing else asks for that number. The address of one request serves both sides
(`src/live/account/CompanyRequestPage.tsx`): the role picks the page, and a manager's own request opens as its buyer's. A manager approves, rejects or asks for changes in a dialog
(`src/live/account/DecisionDialog.tsx`, `src/live/decisions.ts`); the last two need a comment, and a request that changed meanwhile is shown as it stands. That needs
`store.companyApprovals`, `store.companyApproval`, `store.waitingCompanyApprovals`, `store.decideCompanyApproval` and `companies.companyPeople` for the names; a server or a key without them is told on the page.
For a buyer the key needs
`store.askCompanyApproval`, `store.myCompanyApprovals`, `store.myCompanyApproval`, `store.reviseCompanyApproval` and `store.withdrawCompanyApproval`. The review page tells that the managers and accountants of the company see the order.
The key needs `companies.myCompanies`, `store.companyPrices` and `store.quoteCompanyCart`.

Whoever may buy for a company finds "Price table" in the account menu (`src/live/account/PriceTablePage.tsx`, `/account/company/prices`): every product on sale with its
code, options, stock, the prices of the chosen company and their breaks, asked 100 at a time (`src/live/useCompanyPrices.ts`). The search, category and stock filter are those
of the listing and live in the address; the text typed is also looked up as a code (`src/live/priceTable.ts`), and what has it stands first. The key needs
`store.productsByCode`; without it, or with an older server, nothing is found by a code and the rows show no codes. Pages that order for a company stand in
`src/live/account/ForBuyers.tsx`, which offers the companies to somebody who buys for themselves and tells everybody else what the page is for.
A quantity typed in a row stays over searches, filters and further pages (`src/live/useTableOrder.ts`) and shows the price of the break it reaches. One button adds
all of them (`addRows` in `src/live/priceTable.ts`): each goes in whole or is refused with its reason, and what is refused keeps its quantity. The company page
starts with links to the pages that order; they choose its company in the header first and show only to a role that may buy.

The same people find "Order by code" there (`src/live/account/BulkOrderPage.tsx`, `/account/company/bulk`): a pasted list of codes and quantities, read by the rules in
`src/live/bulkList.ts`, whose codes are looked up in parts of 50 (`src/live/useBulkList.ts`; `store.productsByCode`, and a server or a key without it is told on the page).
Each line shows the code and the quantity that were read and one state, counted with what the cart already holds. The amounts are those of the company's quote for the ready
lines alone; a quote that fails or is refused leaves the states, and one that does not agree with the lookup reads the codes again once. Only ready lines go into the cart,
with the family's picture when `store.familyCards` answered it, and the others stay in the list. The list lives in the page: another company, a sign-out or leaving the page drops it.

Whoever is in a company finds "Company" in the account menu (`src/live/account/CompanyPage.tsx`, `/account/company`, one company by `?company=<id>`): its details, their role and their limit;
managers and accountants also see the people, and a manager changes the role, the name and the limit of the others and removes them
(`src/live/account/CompanyPeople.tsx`, `src/live/account/PersonDialog.tsx`). What a role may do on the pages is decided in `src/live/memberships.ts`; the server
decides for real. A limit is typed as the language writes amounts (`parseAmount` in `src/lib/money.ts`), and an amount that could mean two things is asked for
again. Nothing of it is stored in the browser, and a server or a key without the calls shows no entry. The key needs `companies.myMemberships`,
`companies.companyPeople`, `companies.setPersonRole`, `companies.setPersonName`, `companies.setPersonLimit`, `companies.clearPersonLimit` and `companies.removePerson`.
Below the people a manager finds the open invitations, invites by email and withdraws (`src/live/account/CompanyInvitations.tsx`, `src/live/invitations.ts`). An invitation
whose sender is no manager any more is marked as not working, by the list of people. The key needs `companies.companyInvitations`, `companies.invitePerson` and
`companies.withdrawInvitation`; without the first there is no such section.
The link of an invitation mail opens `/invitation` (`src/live/account/InvitationPage.tsx`): the company, the role and the expiry before sign-in, then the way through sign-in or
registration and back, the verified email, and accepting. Its token leaves the address before anything renders and stays in the session storage of the tab
(`src/live/account/invitationLink.ts`) until it is used, over, or the person signs out; only "Sign out and use another account" on that page keeps it. The key needs
`companies.lookAtInvitation` and `companies.acceptInvitation`.
Below the invitations, managers and accountants find the orders of the company (`src/live/account/CompanyOrders.tsx`), each with a page of its own
(`/account/company/:companyId/orders/:id`, `src/live/account/CompanyOrderPage.tsx`). The maker is named by the list of people, and somebody who is not in it any more is
"a former person". A server or a key without `store.companyOrders` and `store.companyOrder` shows no orders.

A product with an offer of `subscriptions` is bought one time or subscribed to: `src/features/subscribe/BuyChoice.tsx` on its page leads to `/subscribe/<product>`
(`src/live/SubscribePage.tsx`, `src/live/subscribing.ts`; `docs/reference/subscriptions.md`, **The start page**).

The checkout (`src/live/checkout/`, `/checkout`) asks for sign-in or goes on without an account, then takes the delivery method
(`GET /store/delivery-methods`) and then the email and address. With a parcel locker the customer finds one on the delivery step (`LockerSearch.tsx`,
`POST /shipping/lockers/search`; the key needs `shipping.searchLockers`) and then gives only a name, email and phone: the page sends the locker's code and no
street. A method of a kind the page does not know is not offered. What was given stays in this tab's session storage and is
cleared on sign-out or a change of user. The review page orders and pays (`placeOrder.ts`): the guest, the order, its address and
the payment, each repeatable without a second order, then the provider's page, which returns to `/orders/<id>`. Where the listing of providers names payment methods, the customer chooses card or BLIK (`PaymentChoice.tsx`), can change it on the unpaid order, and the paid order names it. That page shows
the order's state and summary, pays again or cancels, and empties the cart of what a paid order bought. For an order to a parcel locker it names the locker, also before the payment; where the order has none it offers the search, with name, phone and email, instead of the payment, and the same on a paid order (`src/live/OrderLockerChoice.tsx`; the key needs `shipping.getMyShipment`). A paid order's page also asks for a return, shows each return with its
history and the shop's texts, and withdraws one not answered yet (`src/live/ReturnsSection.tsx`); a server without the
returns operations shows none of it. When a paid order is short of stock its customer waits or takes all the money back there, and asks for a
mismatched payment of an unpaid order back (`src/live/OrderProblem.tsx`). The product page shows a family's public reviews and lets a signed-in customer write, change and
delete theirs (`src/live/ReviewsSection.tsx`, `src/live/OwnReview.tsx`), as does a delivered order's page; a server without the
reviews operations shows none of it. While the server follows a parcel the page tells its carrier, state, expected day and way
(`src/live/ParcelParts.tsx`), with the time of the carrier's last answer, and reads the shipment again every 20 seconds
(`src/live/useShipment.ts`): not in a hidden tab, and no more once it is delivered or back, after three reads without an answer or half an hour without
news, when a button goes on. The server must list the app's
origin in `STORE_RETURN_ORIGINS`. What the storefront key needs is in `docs/reference/shop.md`.

A signed-in customer pays with a gift card, whole or in part (`src/live/giftCards.ts`, `src/live/checkout/GiftCardParts.tsx`): the review page offers the cards of the account and a field for a code, counts what
is left and offers only the ways to pay that take it. The order's page has the word on what the card pays: a press that finds another amount than was shown, or gets no answer about the card, ends there with nothing charged, and there
the card is changed. An order for a company and a subscription take none. Without an answer about the cards, or with gift cards switched off, nothing is said of them; a card that is on an order is always shown. The key needs the five
operations of `docs/reference/shop.md`, **The storefront key**, Paying with a gift card.

On "Gift cards" (`/account/gift-cards`) a customer with an account also buys a card for somebody (`src/live/giftCardSales.ts`, `src/live/account/BuyCard.tsx`) and leaves for the provider's page. A repeat after a lost answer goes on
with the same purchase. The form shows only while cards are sold. The cards bought are listed with how each stands (`src/live/account/BoughtCards.tsx`): an unpaid one is asked about for a while and can be paid for, and a sent one that nobody added is
mailed again. The key needs the five operations of Buying a gift card.

A signed-in customer saves and removes cards on "Payment methods" (`src/live/account/PaymentMethodsPage.tsx`, `/account/payment-methods`). The entry shows only while the
server can save a card or there is one to remove. Adding shows the server's consent, sends its version along and leaves for the provider's page; whoever comes back has
`payment_saving` in the query, which leaves the address before anything renders (`src/live/savingReturn.ts`), stays in the session storage of the tab and is asked about until
the saving has ended, for about a minute and a half at a time. Both builds share the words (`src/i18n/paymentMethods.ts`).

A signed-in customer, a guest too, sees their points on "Points and levels" (`src/live/account/PointsPage.tsx`, `src/live/loyalty.ts`, `/account/loyalty`): what can be used, what waits
and until when, the level and the history. The entry shows only while the server says that points are on. Points switched off, an older server and a key without
`loyalty.myPoints` and `loyalty.myHistory` show nothing; no answer is told as such. Days are those the server names, in UTC. Both builds share the words
(`src/i18n/loyalty.ts`) and the view (`src/features/points/PointsView.tsx`).

The live build uses `useI18n` (`src/i18n/core.ts`), which has no default currency. `tests/live-graph.test.ts` fails
when the live entry reaches a mock module or the mock demo's PLN money.

## Demo media of the fake ERP

`node tools/demo-media/render.mjs` renders the demo products from the design system's procedural 3D models into
`modules/erp/demo-media/` (WebP pictures and one GLB). It needs Chrome (`CHROME` overrides its path) and `npm install`.

## The demo bar

The slim bar at the top of every shop page:

| Control | What it does |
| --- | --- |
| Play demo | Runs one scripted journey with "Under the hood" on: intent search → product → 3D configurator → cart → checkout → payment confirmation → ERP confirmation → shipment → delivered. It calls the same flow functions the pages call (`src/demo/play.ts`). |
| Jump to a state | Search box over 136 named states: every page, and each page's edge cases (reservation expiring, payment declined, out of stock after payment, amount mismatch, empty, loading, backend down …). |
| Forge / Paper / Pop | Switches the skin live. |
| Dark / Light | Each skin has both. |
| Shopper / Business | B2C or B2B view (net prices, company features). |
| PL / EN | Every string is in both languages. Prices are in PLN. |
| Network | Normal, slow, empty, backend down: drives the loading, empty and error state of every page. |
| Under the hood | Shows what the platform does: an animated system diagram (Shop, Swarog, Odoo, Stripe), a live event stream with payloads, and markers on data that came from the ERP or the payment provider. A side rail from 1536 px wide; a button with a live ticker below that. |

Features the backend does not have yet are marked **Planned** in the event stream and in the library.

## Page map

### Shop

| Route | Page |
| --- | --- |
| `/` | Home: hero, categories, "Forged this week" drop with countdown and waitlist, personalised rows, proof, how it is made |
| `/products` | Product listing: filters in the URL (`category`, `max`, `stock`, `wood`, `engr`, `rating`, `sort`), grid or list, mobile filter drawer |
| `/search?q=` | Search: classic results with facets and "did you mean", or the agent's reasoned picks for a request written in plain words |
| `/product/:id` | Product page: gallery and 3D view, variants, live stock, engraving, buy box, ask-the-agent, specs, care, reviews with agent summary, questions, bundles, recommendations |
| `/subscribe/:id` | Subscribing to a product (care oil): rhythm, quantity, delivery, address, card, the total and the consent; signed out, no card, no address, a changed price, no answer |
| `/product/:id/configure` | 3D configurator: handle wood, finish, engraving, live itemised price |
| `/compare` | Compare up to three products, with the agent's comparison on one criterion |
| `/wishlist` | Wishlist with price-drop and back-in-stock alerts |
| `/cart` | Cart: stock re-check, one-supplier rule, save for later, gift mode, sets, promo and gift-card codes, free-delivery meter |

### Checkout

| Route | Page |
| --- | --- |
| `/checkout` | Sign in or continue as guest; starting reserves the stock for 35 minutes |
| `/checkout/delivery` | Courier, parcel locker picked from a list beside the drawn map, pickup at the forge |
| `/checkout/address` | Address (saved addresses, company and NIP in the business view, gift recipient and date); with a locker only name and phone |
| `/checkout/payment` | Review and pay (card or BLIK) |
| `/pay/:checkoutId` | Simulated payment-provider page (outside the shop shell; test values only; demo outcome picker) |
| `/checkout/confirming/:orderId` | "Confirming your payment": the order is pending until the provider's confirmation arrives |
| `/checkout/confirmed/:orderId` | Order confirmed |
| `/checkout/expired` | Reservation expired; reserve again |

### Account

| Route | Page |
| --- | --- |
| `/signin`, `/register`, `/reset` | Sign in, register, reset password |
| `/account` | Overview |
| `/account/profile`, `/account/addresses`, `/account/notifications` | Profile and settings |
| `/account/orders` | Order history |
| `/account/orders/:id` | Order detail in every order and shipment state, the way of the parcel with what to do when it waits, was not handed over or comes back, the four edge cases, the agent's plain-words explanation |
| `/account/orders/:id/return` | Return request: guided conversation or classic form |
| `/account/returns/:id` | Refund status |
| `/account/loyalty` | Points: to use, waiting, the levels with their rates, the history |
| `/account/subscriptions` | Subscriptions (care oil): starting, active, paused, ended, a charge on its way, what is in the way of a delivery, and the changes with the new total or day before each |
| `/account/payment-methods` | Saved cards: add after the consent, remove with the warning about repeated payments |
| `/account/alerts` | Back-in-stock, price-drop and drop-waitlist alerts |
| `/account/gift-cards` | Gift cards: balance, buy, send on a date |
| `/account/agent` | My agent: connection, budget and limits, approvals, activity |

### Business (B2B)

| Route | Page |
| --- | --- |
| `/b2b` | Company account (or the entry prompt) |
| `/b2b/users` | Company users, roles, spending limits |
| `/b2b/bulk` | Bulk order from a pasted list of codes |
| `/b2b/catalogue` | Net-price catalogue with quantity breaks |
| `/b2b/invoices` | Invoices; `?invoice=<id>` opens one as a Polish VAT invoice |
| `/b2b/approvals` | Order approvals: manager and buyer views |

### Other

| Route | Page |
| --- | --- |
| `/about` | About the forge and this demo |
| `/care`, `/care/:id` | Care guides |
| `/contact`, `/faq` | Contact form (sends nothing), searchable FAQ |
| `/library` | Component library: every token and component in every state; a switch shows each specimen in all three skins |
| `/maintenance` | Maintenance page (outside the shop shell) |
| any other path | 404 |

The assistant chat panel opens from "Ask" in the header on every shop page.

## Where things live

```
src/api/contract/   typed contracts, one per area (catalog, orders, checkout, account, agent, b2b, browse, content, help)
src/api/            the mock implementations behind those contracts; src/api/mock/seed/ holds the data
src/api/mock/control.ts   latency and fault switch used by every call (respond())
src/state/          client state: cart, checkout flow, session, settings, lists, chat, hood events, demo clock
src/pages/          one file per page
src/features/       page parts grouped by area (agent, checkout, orders, product, browse, b2b, hood, library …)
src/i18n/           bilingual dictionaries, one per area
src/demo/           demo states (states/*.ts) and the Play demo script (play.ts)
src/app/            router (Root.tsx), shell, demo bar, state views
tests/              token checks and the rule that app code has no inline styles, raw colours or arbitrary values
```

Swapping the mock for a real backend means implementing the contracts in `src/api/contract/`.

### 3D models

The viewer draws a procedural model for every product (blade, pan, axe …) from the design system's
`src/three/procedural.ts`. To use a real model, put a `.gltf` or `.glb` file next to
`../shop-design-system/src/three/models/chef-knife.gltf` and add it to the `models` map in
`src/api/mock/seed/catalog.ts` (family id → file URL). The chef knife already loads a glTF file this
way. If a file fails to load, the viewer falls back to the procedural model.

### Scripted checks

`window.kovanDemo.states()` lists the demo states; `window.kovanDemo.enter(id)` prepares one and
returns its path. This is how the states were swept in a browser.

## What was checked

- `npm run typecheck`: clean. `npm test`: 64 of 64 pass. `npm run build`: builds.
- Every route and all 122 demo states were opened in a browser at desktop width, and again at 375 px:
  each renders its heading, none crashes, the console stays free of errors, and no page scrolls sideways
  at 375 px (one exception below).
- Play demo was watched end to end once (search → … → order confirmed).
- Looked at by eye: home, product, configurator, agent search, cart, checkout steps, order confirmed,
  order detail, the hood rail, Forge dark and Pop light, the mobile home and delivery step.

## Missing or partial

Not everything was looked at by eye, and nothing was tested with a screen reader. Known gaps:

- **Accessibility is built in but not audited.** Focus handling, live regions and keyboard patterns are in
  the components; no manual keyboard pass over every page and no screen-reader pass was done. The `line`
  colour on the page background is below 3:1 (it is decorative; controls carry a second cue).
  `Button size="sm"` and `Chip` are 36 px high, under the 44 px target, and are used in dense rows.
- **No component or end-to-end tests.** The tests cover the token build and the styling rule only.
- **`/pay/:id` and `/maintenance` have no demo bar** (they are deliberately outside the shop shell). The
  provider page shows the Play demo caption; leaving maintenance is by its link back to the shop.
- **Play demo does not drive the chat panel**; the agent part of the run is the intent search.
- **Hood rail needs 1536 px.** Below that the panel is a sheet behind a button; a ticker shows each new event.
- **One real glTF model** (chef knife, generated by a script). Every other product uses the procedural model.
- **Checkout rescue:** "Keep my place" confirms and emits a planned event but does not move the timer;
  undoing a swap restores the cart, not the reservation list.
- **Cart:** the "stock moved since you added this" banner is coded but the mock stock never changes, so it
  does not show. Saved-for-later items can be moved back but not deleted.
- **Orders:** the money back for an order short of stock and the return of a mismatched payment stay asked for; no mock confirms them.
  The expected date of a return's refund is an estimate (5 days).
- **Returns:** whole lines only in the guided flow; an exchange is recorded as a reason; no seeded return
  is in the rejected state; the note in the classic form is not stored.
- **Notifications:** the loyalty topic and "pause everything" are kept locally, not in the account API.
- **B2B:** undo of an approval decision bypasses the mock API. The open VAT invoice is 7 px wider than a
  375 px screen. Seller and bank details on invoices are deliberately fake.
- **Library:** with "all three skins" on, radio groups in the three copies of a specimen share a name, so
  picking in one copy can clear another. `ProviderFrame`, `Article` and `MobileNav` are described, not
  mounted (they own a page landmark or are fixed to the screen).
- **Polish copy** is written to be gender-neutral but was not proofread by a native reader.
- **Bundle:** one 1.7 MB script (530 kB gzipped) plus a 600 kB 3D chunk; no route-level code splitting.
- **Agent features are scripted.** Search, answers, summaries and the chat follow rules over the mock data
  (`src/features/agent/`); there is no model call.
