# KOVAN demo shop: design system and working mockup
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-20: the brief, kept word for word under **Brief** below. Its opening: "Build two things for a flagship
demo shop called KOVAN, in this order: 1. A complete new design system. 2. A working mockup of EVERY page and EVERY
feature listed below, built only from that design system." "Nothing in this brief is optional." "Write only into two new
folders." "Do not modify anything else in the repository. In particular leave `UILayout/design-system/`,
`UILayout/portal/` and `UILayout/redesign/` untouched." Every step cites the Brief section it delivers; page numbers,
agent feature numbers and state names in the steps are the Brief's.

Outcome: `UILayout/shop-design-system/` holds the tokens (JSON source and generated CSS), three skins with dark and light
modes, fonts, logo, icons, illustrations, every component of the Brief with its states and usage notes, and the patterns.
`UILayout/shop/` is a Vite app that imports only from it and serves all 34 pages on mock data, with the demo bar, the
state picker, "Under the hood", the agent features and "Play demo".

Excluded: any backend code or contract change; real network calls, real payments, third-party map tiles and model APIs; a
verifyctl stage or other repo gate for the app; `.claude/launch.json`; the C# client, Weles, admindiff and admincheck.
Files outside the two folders: this plan, and two lines in the root `.loreignore` (open question 1).

Already made, 2026-12-20: the design canvas "KOVAN shop" (claude.ai artifact `T3DCUCtWfVJo1wHh9ZPzoS`, private to the
owner) with six boards: foundations, controls, commerce / platform / agent components, home, product page with "Under the
hood" on, mobile "confirming your payment". It fixes the look (colour roles, type, radius, motion names, component
shapes). Its sources are the artifact's `project/*.dc.html`; the main session saves them to a folder and names it in the
Step 1 brief, and Step 1 copies them into the design system as the visual reference subagents can open.

Size: 55 steps, 50 of them implementer steps at the top tier, each followed by a `core-reviewer` review
(`.agents/shared/planning-dispatch.md` **Adversarial Diff Review**).

### Overlap with existing work

- `docs/plans/2026-12-20-0750-real-world-shop-plan.md` Step 10a (SWG-383) puts storefront mockups (catalog, product, cart,
  checkout, my orders) in `UILayout/redesign` with the admin design system, as the spec for Step 11 (SWG-386),
  `demos/shop`, embedded HTML that calls the real gateway ops. Why not extend them: the Brief forbids touching
  `UILayout/redesign` and reusing the admin tokens, and KOVAN shows features with no backend yet. KOVAN replaces neither.
- `UILayout/design-system/`: only its file conventions are reused (a `tokens.json` of `{tokens:[{name,value,usage}]}`
  families with a generator writing `tokens.css`, `fonts/` plus `fonts.css`, a note per component; researcher report,
  `UILayout/design-system/build-tokens-css.py:21-51`). Its `bundle.js` returns HTML strings on `window.Swarog` and cannot
  serve React.

### Facts the plan rests on

Read by two researchers and the plan reviewer on 2026-12-20, not LSP-confirmed; each step's implementer re-checks the
ones it relies on.

- **Backend today.** Only `store` exists. `Storefront` (`api/store/api/src/lib.rs:216-285`, every op `auth = "user"`):
  `list_products` and `my_orders` take `{cursor, limit}` and return `{items, next_cursor}` (empty cursor ends,
  `lib.rs:194-207`); `get_product` returns `ProductView {product, offer, stock}`; `start_checkout` takes `{lines:
  CartLine{product_id, quantity}[], idempotency_key}` and returns `Order`; `begin_payment` takes `{order_id, provider}`
  and returns `CheckoutSession {order_id, provider, redirect_url, expires_at}`; `get_my_order`. `Order {id, user_id,
  source, state, currency, total, lines, attention, created_at}` has no expiry field (`lib.rs:123-135`). `OrderState`
  pending, paid, fulfilled, refunded, chargeback, cancelled; `AttentionReason` out_of_stock, paid_after_cancel,
  refund_failed, payment_mismatch (`lib.rs:78-107`). Money is `i64` minor units with an ISO 4217 currency.
- **Statuses.** NotFound (unknown or foreign order, unknown product); Invalid (mixed sources, "a cart holds products of
  one source only", `modules/store/src/orders.rs:569`; mixed currency, `orders.rs:572`; unknown provider,
  `payments.rs:210`); Conflict (short stock; off sale, `orders.rs:575`; same idempotency key with other lines,
  `orders.rs:542`; order not pending or past its expiry, `payments.rs:158,224`; an open session at another provider,
  `payments.rs:235`); Unavailable (`payments.rs:153`); the identity failure of an unauthenticated call.
- **Reservation.** `CHECKOUT_TTL` is 35 minutes (`orders.rs:17`). A new provider session resets the expiry
  (`payments.rs:279`); a repeat `begin_payment` with an open session returns it unchanged (`payments.rs:258-266`). The
  sweep runs every 60 s (`modules/scheduler/src/lib.rs:198`) and cancels pending orders past expiry
  (`orders.rs:147-161`); until it runs such an order still reads `pending` while `begin_payment` answers Conflict.
- **Payment.** `Order.total` is the sum of offer price times quantity (`orders.rs:579`). State moves only on a verified
  provider event or `status()`, never on the return redirect (`modules/store/src/webhooks.rs`). A verified payment on a
  cancelled order revives it with `paid_after_cancel` (`orders.rs:398-412`); another amount or currency, or a second
  payment with another reference in any state, flags `payment_mismatch` and does not pay (`orders.rs:382-397`);
  `out_of_stock` arises only for `own`-source orders (`orders.rs:418-431`) and can come with `paid_after_cancel`.
- **Not in the backend**: variants, categories, images, search, guest identity, delivery address, shipments and tracking
  (shipping and erp are steps 7 to 9 of the real-world-shop plan), and everything under the Brief's "Features beyond the
  current backend". The store's bus topics are only `store.order_paid` and `store.order_refunded`; webhooks are HTTP
  ingress, not topics.
- **Repo.** No `package.json` or lockfile is tracked; nothing scans `UILayout/` by directory. Lore reads only the root
  `.loreignore`, whose `/dist/` is root-anchored, so a nested `.gitignore` does not keep `node_modules/` out of a Lore
  slot. `.claude/launch.json` `admin-mockups` serves `UILayout` statically on port 8765.
- **Versions** (`npm view`, 2026-12-20): vite 8.4.4, react 19.3.1, tailwindcss and @tailwindcss/vite 4.3.5, motion 15.0.3,
  @react-three/fiber 9.8.2, @react-three/drei 10.7.9, three 0.187.0, react-router 8.5.5, typescript 7.1.2, vitest 5.1.2,
  zustand 5.1.0, lucide-react 1.94.0, @vitejs/plugin-react 6.3.1, @testing-library/react 16.3.3, jsdom 31.3.0,
  @fontsource/barlow-condensed 5.3.1, @fontsource-variable/instrument-sans and -jetbrains-mono 5.3.1,
  -bricolage-grotesque 5.3.2.

### Decisions

- **D1 Stack.** The packages above at those versions, npm, `package-lock.json` committed, `engines.node >=24`. Step 1
  installs every one, so no later step writes `package.json` or the lockfile. Each Lore slot runs `npm ci` in
  `UILayout/shop` before its first check. Several packages are new majors: an implementer reads the installed package's
  README and types before using an API, never memory.
- **D2 Design system as source.** `UILayout/shop-design-system/` has no `package.json` and no barrel: the app imports by
  path through the Vite alias `@kovan/ds` to `../shop-design-system/src`, with `resolve.dedupe` for react, react-dom,
  motion, three, @react-three/fiber, @react-three/drei and lucide-react and `server.fs.allow` for the sibling folder.
  `tsconfig.json` includes that folder and maps the alias and every bare specifier to the app's `node_modules` through
  `paths`. Component tests live beside the components and vitest's `include` covers them. The app's only stylesheet,
  `src/styles.css`, holds three lines: `@import "tailwindcss"`, the import of the design system's `index.css` and an
  `@source` for its `src`.
- **D3 Tokens.** `tokens.json` holds the skin-independent families (spacing, radius scale, elevation, borders, motion
  durations, easings and named transitions, breakpoints, z-index, type scale); `skins/forge.json`, `skins/paper.json` and
  `skins/pop.json` are the brand configs (colour roles for dark and light, type families, logo, radius choice, motion
  character, imagery treatment). `build-tokens-css.mjs` (Node, no dependencies, `--check` mode) writes `tokens.css`:
  `:root` families, then one block per `[data-skin][data-mode]` pair, Forge dark first and also on `:root`. `theme.css`
  maps Tailwind utilities to the variables with `@theme inline`. Values come from the canvas foundations board.
- **D4 No one-off styles.** A test scans both folders. In the app: no hex, `rgb(`, `hsl(`, no arbitrary-value utility
  (`[...]`), no `style` prop and no `.css` file besides `src/styles.css`. In the design system: no raw colour outside the
  token and skin JSON and the generated CSS; `style` only for computed geometry (progress width, map and diagram
  coordinates). 3D materials read their colours from the computed CSS variables.
- **D5 Fonts.** woff2 files (latin and latin-ext, for Polish) copied from the @fontsource packages into
  `shop-design-system/fonts/` with their licence texts, declared in `fonts.css`.
- **D6 Icons.** `Icon` takes a name from a closed registry in the design system, drawn by lucide-react, plus KOVAN's own
  glyphs (anvil, flame, hammer, tongs) as SVG.
- **D7 Design system knows no shop types.** Components take generic props (`StatusPill` a tone and a label, `EventCard`
  and `SystemDiagram` their own structural event and system types, `ImageSlot` one of its own silhouette shapes,
  `ProductViewer3D` material parameters). The app maps contract values to those props in `src/lib/present/`, the one
  place an order or shipment state gets its tone and words.
- **D8 Mock API.** `src/api/contract/` holds the typed `ShopApi`. Its `storefront` part repeats today's `Storefront`:
  names, wire field names (snake_case), paging, minor-unit money, statuses and the rules under Facts, so the later swap
  is a transport change. Everything else is a separate namespace listed in `src/api/capabilities.ts` as `proposed`; that
  registry feeds the README list and the library page. Pages import only `src/api/index.ts`.
- **D9 Where the Brief exceeds the contract**, each marked `proposed`: (1) a variant is its own product id with its own
  offer and stock, and the `catalog` namespace groups variant products into a family with option axes, so `CartLine`
  stays `{product_id, quantity}`; (2) engraving and gift wrap are service products added as lines, with the engraving
  text in a proposed `CartLine.custom` (replaced by D1 of `2026-12-29-1640-line-extras-gifts-plan.md`: an extra belongs to a line and is no product); (3) `pricing.quote` turns lines, promo code, gift cards, delivery and gift
  options into `Quote {lines_total, adjustments[], amount_due}`; `Order.total` stays the sum of lines and a proposed
  `Order.amount_due` is what the provider must charge and what `payment_mismatch` compares; (4) a proposed
  `Order.expires_at` feeds the countdown, set by the mock from its own TTL constant, never by the client; the UI treats
  "pending and past `expires_at`" as expired; (5) prices are gross and a proposed `vat_rate` gives the net view, a B2B
  price list changing the unit price; (6) `auth.guest` gives a guest an identity, since every op needs a user; (7) the
  delivery address is a `shipping` op between `start_checkout` and `begin_payment`.
- **D10 Platform events.** Every mock operation emits typed `PlatformEvent`s (`at`, technical `name`, plain text in both
  languages, `source`, `destination`, `path` of systems Shop, Swarog, Odoo, Stripe, `payload`, `proposed`). The two real
  topics keep their names. Proposed names: `erp.stock_received`, `store.reservation_created`,
  `store.reservation_expired`, `store.webhook_received`, `store.webhook_verified`, `erp.order_pushed`,
  `erp.order_confirmed`, `shipping.status_changed`, `notify.sent`.
- **D11 Mock control.** The mock has a virtual clock (speed, jump) and a fault switch per operation (latency, empty,
  Unavailable once, Unavailable always). The state picker and "Play demo" use only these two and seeded scenario
  records. State is in memory, so the payment page round trip is router navigation and the return page loads the order
  by the id in the URL. Skin, mode, language, view and the "Under the hood" switch persist in `localStorage`.
- **D12 Collected registries.** Routes (`src/pages/<area>/routes.tsx`), picker states (`src/demo/states/<area>.ts`),
  dictionaries (`src/i18n/<lang>/<area>.ts`), layout slots (`src/features/<name>/slot.tsx`) and library specimens
  (`<Name>.specimen.tsx` beside each component) are gathered with `import.meta.glob`, so no two steps share a file and
  steps with met dependencies run in parallel slots. `src/app/routes.ts` is the one route table for navigation, the
  README page map and the smoke test.
- **D13 Agent engine.** Local and deterministic, no model call: a rule-based intent parser for Polish and English
  (budget, recipient, use, category), a TF-IDF index over specs, care guides and reviews that returns real passage scores
  (the Brief's retrieval view shows scores), rule-based query rewriting, and typed `AgentAction`s (set filters, navigate,
  propose a cart diff, build a comparison, answer with a citation, propose a substitute). Every action is logged with an
  `undo`; no action can pay.
- **D14 3D.** `ProductViewer3D` (react-three-fiber) loads `public/models/<shape>.gltf`;
  `scripts/build-placeholder-models.mjs` writes seven procedural placeholders (knife, pan, axe, fire tool, hook, candle
  holder, bottle) with named materials `steel`, `handle`, `accent`. A variant changes material parameters; the engraving
  is a canvas texture on the `steel` mesh. The viewer is a lazy chunk; without WebGL the fixed-ratio slot shows the lit
  silhouette.
- **D15 Maps.** `MapFrame` draws a seeded SVG street plan with pins and a route; no tile provider.
- **D16 Payment provider page.** A generic "Hosted checkout (simulated)" at `/pay/sim/:session`, outside the shop shell,
  with no real provider's name, logo or look. It accepts the test card 4242 4242 4242 4242 and any six-digit BLIK code;
  nothing leaves the browser. "Stripe" appears only as a system label in "Under the hood".
- **D17 Languages.** Typed dictionaries with a key-parity test; seeded content carries `{en, pl}`; money and dates go
  through `Intl`.
- **D18 Routing.** One mode: react-router's hash router with `base: './'`, so the build runs from any static path and
  the main session opens it at `http://localhost:8765/shop/dist/` through the existing `admin-mockups` server.
- **D19 Tests.** vitest: token contrast (WCAG AA for every text-on-surface pair of every skin and mode) and `tokens.css`
  in sync; the D4 scan; the mock rules under Facts and D9; the agent parser and ranking; dictionary parity; picker
  coverage against `required-states.ts`; a jsdom smoke render of every route (WebGL mocked); and each page step's own
  logic tests. Not provable by these and left to the browser steps 16a to 16c, then listed in the README: 60 fps, layout
  shift, 44 px targets, mobile layout, focus visibility, screen-reader quality, contrast over the 3D canvas and glows,
  and the real WebGL viewer.
- **D20 Proposed features of our own**, each marked `proposed` in the library page: a forge passport (batch, maker's mark
  and care history per item, on the product and order pages), a care calendar (re-oil and sharpening reminders in the
  account) and a group gift (several people pay for one gift, in gift mode).
- **D21 Every page step** delivers its pages in both languages, with loading, empty and error states through the
  `StateView` pattern, its picker entries, its route entries and `data-demo` anchors for "Play demo", and uses nothing
  the design system lacks: a missing component is reported as a leftover, not built in the app.
- **D22 Files and commits.** No source file passes 1000 lines: seeds are split per category, dictionaries per area,
  specimens per component. Commits use the scope `shop`: `feat(shop): … (kovan-shop-mockup step <id>)`. Comments:
  default none.

**V** in every step means: in `UILayout/shop`, `npm run typecheck`, `npm test` and `npm run build`.

### Open questions for the owner

1. `.loreignore` (blocking): Lore reads only the root file, so Step 1 must add `/UILayout/shop/node_modules/` and
   `/UILayout/shop/dist/` there, a second file outside the two folders. Without it `step submit` picks up
   `node_modules`.
2. Agent definition (blocking): `.claude/agents/mockup-implementer.md` limits that agent to the admin templates and
   forbids invention, so the steps are tagged `core-implementer`. It works with friction: it reads `gamebackend.md`
   first, its hand-off asks for a topology, and the grep budget guard sends searches to `code-scout`. The clean fix is a
   frontend agent definition of the owner's, added to `.agents/shared/plan-tags.toml`; then the tags change with
   `tracker plan tags`.
3. Area: this plan says `store`. If its path patterns do not cover `UILayout/shop/**` and
   `UILayout/shop-design-system/**`, a new area with those patterns is needed before the first `step submit`.
4. D10's proposed topic names are our guess at what the real-world-shop steps 7 to 12 will publish.
5. Step 18 publishes the built app as a private artifact copy; drop it if the shop should stay local.

## Brief

The owner's brief of 2026-12-20, word for word; only the heading levels and line wraps differ.

Build two things for a flagship demo shop called KOVAN, in this order:

1. A complete new design system.
2. A working mockup of EVERY page and EVERY feature listed below, built only from that design system.

The mockup is a running React + TypeScript app (Tailwind, Motion for animation, react-three-fiber for 3D product views)
with real components, routing and state, and all data behind one typed mock API layer (`src/api/`) that we will later
swap for our backend. Nothing in this brief is optional: if a page or feature is listed, it must exist, be reachable by
navigation and be finished.

### Where to put the work

You are working inside an existing repository. Write only into two new folders:

- `UILayout/shop-design-system/` — the design system.
- `UILayout/shop/` — the mockup app (its own package.json, self-contained).

The app consumes tokens and components from the design system folder; nothing is duplicated inside the app. Do not modify
anything else in the repository. In particular leave `UILayout/design-system/`, `UILayout/portal/` and
`UILayout/redesign/` untouched: they belong to a different product (the admin portal) and the shop must not reuse or
change their tokens. You may read `UILayout/design-system/README.md` to see how tokens are organised here and follow the
same file conventions. Add a `.gitignore` in `UILayout/shop/` for `node_modules/` and build output.

### What this is

A demo shop for Swarog, a backend platform. The shop sells nothing for real. Its job is to make two kinds of visitors
want it:

1. Someone who knows nothing about backends, sees a stunning shop and wants one.
2. Someone who needs an ERP integration and wants proof that it works live.

Every decision serves "I want exactly this for my business".

### Brand (swappable)

Demo brand: KOVAN (from the Slavic word for "forged"), a small forge selling hand-forged goods: kitchen knives,
carbon-steel pans, axes, fire tools, hooks, candle holders, plus consumables (care oil, sharpening service). 16 products,
4 categories, variants (size, handle wood, finish). Visual direction: fire and steel. Dark, warm, near-black backgrounds,
ember orange as the single accent, large confident typography, the product is always the hero, generous space, slow
physical motion (weight, heat, glow), no generic gradients, no stock-photo look. Three skins of the same shop, switchable
live: KOVAN (dark forge), a light minimal skin, and a bold colourful skin. Switching skins must not change layout code.

### Part 1: the design system (`UILayout/shop-design-system/`)

Build this first; the mockup may use nothing that is not defined here.

- Foundations as tokens (JSON source + generated CSS): colour (semantic roles, not raw hex in components), typography
  scale, spacing, radius, elevation, borders, motion (durations, easings, named transitions), breakpoints, z-index.
- One brand config per skin (colours, type, logo, radius, motion, imagery treatment), plus dark and light modes for each.
- Fonts, a KOVAN logo and wordmark, an icon set, illustration style for empty states.
- Components, each with all states (default, hover, focus, active, disabled, loading, error) and sizes: buttons, links,
  inputs, selects, checkboxes, radios, switches, steppers, sliders, search field, chips, badges, tags, tooltips, popovers,
  modals, drawers, toasts, banners, tabs, accordions, breadcrumbs, pagination, skeletons, progress, countdown, avatars,
  rating, price (with net/gross, discount, currency), stock indicator, product card, product gallery, 3D viewer frame,
  variant picker, quantity control, cart line, order summary, address form, payment method picker, timeline, status pill,
  data table, map frame, event card, diff row (added/removed/changed), agent message, agent suggestion, source citation,
  header, mega menu, footer, mobile navigation, demo bar.
- Patterns: page layouts and grids, forms and validation, empty/loading/error states, responsive behaviour, agent
  interaction rules, "Under the hood" markers.
- Documentation: a README on structure and on how to add a new skin, usage notes per component, accessibility notes.
- A component library page in the app that shows every token and component in every state and every skin.

### Part 2: the mockup (`UILayout/shop/`)

#### Demo bar

A slim bar on every screen, clearly separate from the shop. It holds: skin switcher, dark/light switch, "Under the hood"
toggle, B2C/B2B view switch, language switch (Polish/English), a state picker that jumps to any page state listed below,
and a "Play demo" button that runs the scripted scenario.

#### Pages (all required, desktop and mobile, each with its loading, empty and error states)

Shop

1. Home (hero, categories, "forged this week" drop with countdown, personalised rows, social proof).
2. Category / listing (filters, sorting, grid and list views).
3. Search results, classic and agentic (see Agents).
4. Product page (gallery, 3D viewer, variants, stock, delivery estimate, reviews, Q&A, recommendations, ask-the-agent).
5. Product configurator (handle wood, finish, engraving previewed on the 3D model, live price).
6. Compare (2–3 products).
7. Wishlist.
8. Cart (lines, promo code, gift card, free-shipping progress, gift mode, bundles).

Checkout

9. Sign in / continue as guest.
10. Delivery address.
11. Delivery method (courier, parcel locker picked on a map, pickup).
12. Payment method (card, BLIK) and review.
13. Payment provider page (simulated hosted page).
14. Confirming your payment (resolves by itself; slow and failed variants).
15. Order confirmed.
16. Reservation expired.

Account

17. Sign in, register, password reset.
18. Account overview and profile, addresses, notification settings.
19. Order history.
20. Order detail with live tracking timeline and map, reorder.
21. Return request and refund status.
22. Loyalty (points, tiers, what you get next).
23. Subscriptions (care oil, sharpening service).
24. Alerts (back in stock, price drop).
25. Gift cards.

Agents

26. Chat panel (available everywhere, drives the page).
27. "My agent": setup, budget and limits, approval requests, activity history.

B2B

28. Company account and users.
29. Bulk order by SKU list.
30. Net-price catalogue view.
31. Invoices.
32. Order approval by a manager.

Other

33. About the forge, care guides, contact, FAQ, 404, maintenance.
34. Component library page.

#### Backend rules the UI must respect (real; design every state)

- Products and stock come from an external ERP (Odoo). Stock is live: show "3 left", "out of stock", and a refusal when
  adding more than is available.
- Starting checkout reserves the items for 35 minutes. Show a calm countdown; design the "reservation expired" state and
  the way back.
- Checkout order: start checkout → delivery address → redirect to the payment provider → return.
- An order is paid only when the payment provider confirms it in the background, never on the customer's return.
- Order states: pending, paid, fulfilled, refunded, chargeback, cancelled (checkout expired). Shipment states: awaiting,
  shipped (optional tracking number), delivered, cancelled. Order detail must exist in every one of them.
- Edge cases need real screens with human wording: paid but an item went out of stock (we refund or the customer waits),
  payment arrived after the order was cancelled (order is revived), refund in progress, amount mismatch.
- A cart holds products from one supplier source only. Make this invisible when possible and graceful when not.
- Prices in PLN, payment by card and BLIK.

#### "Under the hood" mode (a headline feature)

Off by default; the shop is a normal shop. On: a side rail and inline markers show, live and in plain language with the
technical name beside it, what the platform is doing as the visitor acts: stock level received from the ERP, reservation
created with its expiry, payment webhook received and verified, order sent to the ERP, ERP confirmed it, shipment status
came back, notification sent. Each event is a card with a timestamp, source and destination system (Shop, Swarog, Odoo,
Stripe) and an expandable payload. Include an animated system diagram that lights up the path each event takes. It must
work on every page, be beautiful enough to screenshot and clear enough for a non-technical visitor to follow.

#### Agents, woven into the shop

Rule: the agent operates the same UI the customer sees, proposes, and the human always confirms payment. Every agent
action is visible and reversible.

1. Agentic product search (RAG): the search bar takes intent ("gift for my father under 400 zł who cooks a lot"). Results
   come with a one-line reason each and the sources used (specs, care guides, reviews), with the matching passage
   highlighted. In "Under the hood" mode show the retrieval: query rewriting, retrieved passages with scores, final
   ranking.
2. Ask on the product page: answers appear in place and highlight the part of the spec they came from.
3. Compare on demand: the agent builds the difference table for the criterion the customer names.
4. Agent-built cart: shown as a diff (added, swapped, price before and after), accepted in one click.
5. Checkout rescue: reservation about to expire or an item gone, the agent offers a substitute instead of an error.
6. After purchase: order status explained in plain language, returns handled as a guided conversation.
7. Review summary: what buyers praise and complain about, with citations.
8. "My agent": the customer gives their own AI agent an account with a budget, per-order limit and allowed categories;
   the agent shops through the API; the customer sees its activity feed and approves or rejects purchases.
9. Chat panel: one entry point among these; it changes filters, cart and navigation rather than answering in a bubble.

#### Features beyond the current backend

Do not limit features to what a backend "probably" supports; we will build the backend for them. All of these are
required in the mockup: reviews with photos and Q&A, wishlist, back-in-stock and price-drop alerts, recently viewed,
personalised home and recommendations with a visible reason, configurator with engraving, bundles, gift mode (wrap,
message card, chosen delivery date, another person's address, prices hidden), loyalty, promo codes, gift cards,
free-shipping progress, parcel-locker map, live delivery estimates, live tracking with map, one-click reorder,
subscriptions, tasteful live social proof, weekly drops with countdown and waitlist, the full B2B view. Propose further
features of your own where they fit, and mark each proposed one in the component library page so we can review them.

#### Product imagery

Products will be 3D renders supplied later. Build image slots with fixed aspect ratios and a 3D viewer that loads a glTF
model (drag to rotate, zoom, variant changes material, engraving preview). Use tasteful neutral placeholders that match
the lighting direction; never fake photos.

#### Mock data

Seed all 16 products with variants, specs, care guides, reviews and Q&A; several customers; orders in every order and
shipment state including the edge cases; a B2B company with users, invoices and pending approvals; a loyalty history;
active subscriptions; an agent with a budget and an activity log; a realistic event stream for "Under the hood".

### Quality bar

Award-level e-commerce: 60 fps motion, considered micro-interactions (add to cart, variant change, countdown, payment
confirmation), keyboard and screen-reader accessible, WCAG AA contrast in every skin and mode, reduced-motion support,
skeletons instead of spinners, no layout shift, mobile and desktop equally finished.

### Definition of done

- The design system folder is complete and documented; the app imports from it and defines no tokens or one-off styles
  of its own.
- All 34 pages exist, are reachable by normal navigation, and render correctly in three skins, dark and light, Polish
  and English, mobile and desktop.
- Every state named in this brief can be reached from the demo bar state picker.
- Every agent feature and every "beyond the backend" feature works end to end on mock data.
- "Play demo" runs the full scenario with "Under the hood" on: intent search → product → configure → cart → checkout →
  payment confirmation → ERP confirmation → shipment → delivered.
- Finish with a short `UILayout/shop/README.md`: how to run it, a page map with routes, and a list of anything from this
  brief that is missing or partial.

## Steps

### Step 1 (SWG-440): App scaffold and token pipeline [core-implementer, fable, medium]

(a) Root `.loreignore` (two lines, open question 1). `UILayout/shop/`: `package.json`, `package-lock.json`, `.gitignore`
(`node_modules/`, `dist/`), `vite.config.ts`, `tsconfig.json`, `index.html`, `src/main.tsx`, `src/styles.css`,
`src/app/App.tsx` (one page showing the Forge tokens), `tests/tokens.test.ts`, `tests/no-raw-styles.test.ts`.
`UILayout/shop-design-system/`: `tokens.json`, `skins/forge.json`, `build-tokens-css.mjs`, `tokens.css`, `theme.css`,
`index.css`, `reference/canvas/*.dc.html` (copied from the folder the brief names). (b) First: every later step builds and
tests inside it. (c) D1 to D4, D18; Brief "Part 1" foundations. npm scripts `dev`, `build`, `typecheck`, `test`,
`tokens`, `tokens:check`. Tests: contrast of Forge dark and light, generator `--check`, the D4 scan. Verification: V.

### Step 2a (SWG-441): Paper and Pop skins and fonts [core-implementer, fable, medium]

(a) `shop-design-system/skins/paper.json`, `skins/pop.json`, `fonts/`, `fonts.css`, `src/theme/skin.ts` (reads and sets
`data-skin` and `data-mode`), `shop/scripts/copy-fonts.mjs`. (b) After 1. (c) D3, D5; Paper is light first and Pop keeps
a 2 px ink outline, as on the foundations board. Tests: contrast for all six blocks; every `@font-face` file exists.
Verification: V.

### Step 2b (SWG-442): Logo, icons and illustrations [core-implementer, fable, medium]

(a) `shop-design-system/brand/` (KOVAN mark and wordmark SVG, one logo entry per skin), `src/brand/Logo.tsx`,
`src/icons/Icon.tsx`, `src/icons/registry.ts`, `src/icons/kovan.tsx`, `src/illustrations/Illustration.tsx` (empty cart,
no results, no orders, error, 404, maintenance, offline, expired: line drawings in token colours). (b) After 1; beside
2a. (c) D6. Tests: every registry name resolves; every illustration has a text alternative. Verification: V.

### Step 3a (SWG-443): Components: actions and text inputs [core-implementer, fable, medium]

(a) `shop-design-system/src/components/`: `Button`, `Link`, `Input` (with textarea), `Select`, `SearchField`, each
`<Name>.tsx`, `<Name>.md` (usage and accessibility notes), `<Name>.specimen.tsx` (D12) and `<Name>.test.tsx`. (b) After
2a and 2b; sets the file convention every component step copies. (c) Brief component list. States default, hover, focus,
active, disabled, loading, error, forced for the library through a `data-state` attribute; sizes sm, md, lg; real
`button`, `a`, `input` and `label` elements; focus ring from the border tokens; `SearchField` has the intent look of the
controls board. Tests: keyboard behaviour, disabled and error semantics, loading blocks a second press. Verification: V.

### Step 3b (SWG-444): Components: choice and range [core-implementer, fable, medium]

(a) `Checkbox`, `Radio`, `Switch`, `Stepper`, `Slider` in the 3a convention. (b) After 3a. (c) Native inputs under the
drawn control; the slider has two thumbs with arrow-key steps. Tests: keyboard model of each, group semantics, slider
bounds. Verification: V.

### Step 3c (SWG-445): Components: small feedback [core-implementer, fable, medium]

(a) `Chip`, `Badge`, `Tag`, `Banner`, `Skeleton`, `Progress`, `Countdown`, `Avatar`, `Rating`. (b) After 3a. (c)
`Countdown` is tabular, takes its end time and a clock as props and turns to the warning role under five minutes;
`Skeleton` reserves its final size; motion uses the named transitions and stops under `prefers-reduced-motion`. Tests:
countdown thresholds and zero, rating text alternative, progress bounds. Verification: V.

### Step 3d (SWG-446): Components: overlays [core-implementer, fable, medium]

(a) `Tooltip`, `Popover`, `Modal`, `Drawer`, `Toast` (with its provider). (b) After 3a. (c) Overlays trap focus, close
on Escape and return focus; toasts announce through a live region and carry an optional undo action. Tests: focus trap
and return, Escape, toast announcement and undo. Verification: V.

### Step 3e (SWG-447): Components: structure [core-implementer, fable, medium]

(a) `Tabs`, `Accordion`, `Breadcrumbs`, `Pagination`, `DataTable`, `Timeline`, `StatusPill`. (b) After 3c. (c) D7 for
`StatusPill`; `DataTable` is a real table with sortable headers and a stacked form under `md`; `Timeline` marks done,
current and coming. Tests: tabs and accordion keyboard model, table sort, timeline current marker. Verification: V.

### Step 3f (SWG-448): Components: shell [core-implementer, fable, medium]

(a) `Header`, `MegaMenu`, `Footer`, `MobileNav`, `DemoBar`. (b) After 3d (`Drawer`, `Popover`). (c) All presentational:
navigation items, counts and control values through props. `DemoBar` is visually apart from the shop in every skin and
wraps on a phone. Tests: mega menu keyboard model, mobile navigation open and close, demo bar control callbacks.
Verification: V.

### Step 3g (SWG-449): Components: product [core-implementer, fable, medium]

(a) `Price` (net and gross, discount with the lowest price in 30 days, currency, hidden form), `StockIndicator`,
`ImageSlot`, `ProductCard`, `ProductGallery`, `VariantPicker`, `QuantityControl`. (b) After 3c. (c) `QuantityControl`
shows the refusal text when asked past the available stock; `ImageSlot` has fixed ratios and a lit silhouette per shape
(D7). Tests: PLN formatting in both languages, net and gross, refusal at the limit, unavailable variant cannot be picked.
Verification: V.

### Step 3h (SWG-450): Components: cart and checkout [core-implementer, fable, medium]

(a) `CartLine`, `OrderSummary`, `AddressForm`, `PaymentMethodPicker`, `MapFrame`. (b) After 3g. (c) D15; `OrderSummary`
lists adjustments and the amount due and has a gift form without amounts. Tests: address validation (Polish postcode,
required fields, error summary), summary arithmetic display, map pin selection by keyboard. Verification: V.

### Step 3i (SWG-451): Components: platform and agent [core-implementer, fable, medium]

(a) `EventCard` (expandable payload, `proposed` mark), `SystemDiagram` (animated path between named systems),
`HoodMarker`, `DiffRow` (added, removed, changed), `AgentMessage`, `AgentSuggestion`, `SourceCitation` (highlighted
passage, score). (b) After 3c. (c) D7; the diagram lights one event's path with the Heat and Cool transitions and shows
a static highlighted path under reduced motion; plain words lead and the technical name follows in mono. Tests: diagram
path for each system pair, diff row kinds, payload expand and collapse. Verification: V.

### Step 3j (SWG-452): Patterns [core-implementer, fable, medium]

(a) `shop-design-system/src/patterns/`: `PageLayout`, `Grid`, `FormLayout` (validation summary), `StateView` (loading
skeleton, empty with illustration, error with retry), their notes and specimens; `PATTERNS.md` (layouts and grids,
forms, states, responsive behaviour, agent interaction rules, "Under the hood" markers). (b) After 3c and 2b. (c) Brief
"Patterns". Tests: `StateView` branches, validation summary focus. Verification: V.

### Step 3k (SWG-453): 3D viewer and placeholder models [core-implementer, fable, medium]

(a) `shop-design-system/src/three/Viewer3DFrame.tsx`, `ProductViewer3D.tsx`, `materials.ts`, `engraving.ts`, notes and
specimens; `shop/scripts/build-placeholder-models.mjs`, `shop/public/models/*.gltf`. (b) After 3g (`ImageSlot` is the
fallback). (c) D14; Brief "Product imagery". Drag to rotate, wheel and pinch to zoom, arrow keys rotate; the frame holds
its ratio before the chunk loads. Tests: the seven files parse as glTF 2.0 with the three material names; engraving text
reaches the texture; fallback when WebGL is missing. Verification: V.

### Step 4a (SWG-454): Mock API contract and core [core-implementer, fable, medium]

(a) `shop/src/api/contract/` (`storefront.ts`, `money.ts`, `errors.ts`, `events.ts`, `index.ts`), `src/api/mock/`
(`clock.ts`, `faults.ts`, `db.ts`, `storefront.ts`, `checkout.ts`, `payments.ts`, `events.ts`), `src/api/index.ts`,
`src/api/capabilities.ts`, tests beside them. (b) After 1; beside steps 2a to 3k. (c) D8, D9 (4), D10, D11 and every
line under Facts: paging, the statuses, reservation and expiry, the sweep on the virtual clock, paid only on the
simulated verified event, revive, mismatch on amount and on a second reference, `out_of_stock` for the own source,
refund and chargeback, idempotency. Tests: one per rule, each failing if the rule is removed. Verification: `npm run
typecheck`, `npm test -- api`.

### Step 4b (SWG-455): Catalogue contract [core-implementer, fable, medium]

(a) `src/api/contract/catalog.ts` (families, variant axes, categories, specs, media, care guides, `vat_rate`),
`src/api/mock/catalog.ts`, `src/api/mock/seed/index.ts` (the seed loader), tests. (b) After 4a. (c) D9 (1), (2), (5).
Tests: a family resolves each option choice to one product id; a service product can be a line. Verification: as 4a.

### Step 4c (SWG-456): Catalogue seed [core-implementer, sonnet, medium]

(a) `src/api/mock/seed/products/<category>.ts` (four files), `seed/specs.ts`, `seed/care-guides.ts`. (b) After 4b. (c)
Brief "Brand" and "Mock data": 16 families in 4 categories (knives 5, pans 3, axes and fire tools 4, home and care 4,
the last holding care oil and the sharpening service), variants by size, handle wood and finish with their own stock and
price, one family from a second source so the one-source rule can be shown, the engraving and gift wrap services, texts
in both languages. Tests: 16 families, every variant priced and stocked, every text in both languages. Verification: as
4a.

### Step 4d (SWG-457): Catalogue-side extensions [core-implementer, fable, medium]

(a) Contract and mock for `search`, `wishlist`, `alerts`, `recommendations` (each with its reason), `recentlyViewed`,
`socialProof`, `drops` (countdown and waitlist), `reviews` (read, photos, submit), `questions` (read, ask), `bundles`,
`content` (FAQ, about, contact form), `passport` (D20); `seed/reviews/<category>.ts`, `seed/questions.ts`. (b) After 4c.
(c) Brief "Features beyond the current backend". All registered as proposed. Tests: classic search matches both
languages; an alert fires when the mock changes stock or price; a waitlist entry survives the drop's end. Verification:
as 4a.

### Step 4e (SWG-458): Money extensions [core-implementer, fable, medium]

(a) Contract and mock for `pricing` (D9 (3)), `promos`, `giftCards`, `gift` (wrap, message card, delivery date, another
address, hidden prices, group gift), `loyalty`, `subscriptions`, `careCalendar` (D20); their seeds. (b) After 4b. (c)
All arithmetic in minor units; the free-shipping threshold is part of the quote. Tests: quote with promo, gift card and
delivery; a gift card cannot exceed the amount due; `amount_due` drives the mismatch rule; loyalty points per paid order.
Verification: as 4a.

### Step 4f (SWG-459): Delivery, shipping and the order pipeline [core-implementer, fable, medium]

(a) Contract and mock for `delivery` (estimates, parcel lockers, pickup), `shipping` (address op of D9 (7), shipment
states awaiting, shipped with an optional tracking number, delivered, cancelled, tracking positions), `returns`;
`src/api/mock/pipeline.ts` (after paid: ERP push, ERP confirmation, shipment awaiting, shipped, delivered, each with its
D10 event and a notification, on the virtual clock). (b) After 4a and 4e. (c) Brief "Backend rules" and "Under the
hood". Tests: the pipeline reaches delivered in order on a clock jump; a cancelled shipment stops it; a return leads to
`refunded`. Verification: as 4a.

### Step 4g (SWG-460): Identity and account [core-implementer, fable, medium]

(a) Contract and mock for `auth` (sign in, register, password reset, D9 (6) guest), `account` (profile, addresses,
notification settings); tests. (b) After 4a. (c) A storefront call without a session fails with the identity status.
Tests: guest then sign-in keeps the cart's order; reset flow states. Verification: as 4a.

### Step 4h (SWG-461): Customers and orders seed [core-implementer, sonnet, medium]

(a) `seed/customers.ts`, `seed/orders/` (one file per group: order states, shipment states, attention cases). (b) After
4f and 4g. (c) Brief "Mock data": several customers; one order in each order state and each shipment state, the four
attention cases and a refund in progress, each built by replaying the mock's own operations and pipeline so its event
history is real. Tests: one order per state and per attention reason; each seeded order has its event history.
Verification: as 4a.

### Step 4i (SWG-462): B2B and agent account [core-implementer, fable, medium]

(a) Contract and mock for `company` (users and roles), `priceLists`, `bulkOrder`, `invoices`, `approvals`,
`agentAccount` (budget, per-order limit, allowed categories, activity feed, approval requests); `seed/company.ts`,
`seed/agent.ts`. (b) After 4e. (c) One company with users, invoices and pending approvals; one agent with a budget and
an activity log; an agent purchase over a limit or outside its categories becomes an approval request, never an order.
Tests: limit and category checks, approval turns into an order, net and gross agree, an unknown SKU in a bulk list is
reported per line. Verification: as 4a.

### Step 5a (SWG-463): Shell and router [core-implementer, fable, medium]

(a) `shop/src/app/` (`App.tsx`, `routes.ts`, `router.tsx`, `slots.ts`, `ShopLayout.tsx`, `CheckoutLayout.tsx`,
`AccountLayout.tsx`, `ErrorBoundary.tsx`), `src/demo/DemoBarHost.tsx`, `tests/routes.test.tsx`. (b) After 3a to 3j and
4a. (c) D12, D18; Brief "Demo bar". Layouts render the collected slots, so later features add no layout edits; the demo
bar's picker and "Play demo" controls are present and filled by 15a and 15b. Tests: smoke render of every registered
route; an unknown route renders the 404 slot. Verification: V.

### Step 5b (SWG-464): Stores, languages and presenters [core-implementer, fable, medium]

(a) `src/state/` (`demo.ts`, `cart.ts`, `session.ts`, `catalogFilters.ts`), `src/i18n/` (`index.ts`, `en/common.ts`,
`pl/common.ts`), `src/lib/query.ts` (the one data hook giving loading, empty, error and data), `src/lib/present/`
(order, shipment, attention, money), `tests/i18n.test.ts`. (b) After 5a, 4e and 4f. (c) D7, D11, D17. The cart store
keeps the one-source rule out of sight by splitting into two checkouts with a plain explanation when it cannot;
catalogue filters live in the URL. Tests: dictionary parity; cart split by source; every order state, shipment state and
attention reason has a presenter in both languages; persisted demo settings restore. Verification: V.

### Step 6 (SWG-465): Under the hood [core-implementer, fable, medium]

(a) `shop/src/features/hood/` (`store.ts`, `slot.tsx`, `HoodRail.tsx`, `HoodSheet.tsx` for mobile, `useHoodMarker.ts`),
`src/i18n/*/hood.ts`. (b) After 5b and 3i. (c) Brief "Under the hood". Off by default. On: a side rail on desktop and a
bottom sheet on mobile on every layout, the diagram lighting each new event's path, cards in arrival order, inline
markers next to the element an event concerns. Tests: an event reaches the rail and its marker; switching off unmounts
both; a proposed event shows its mark. Verification: V.

### Step 7 (SWG-466): Agent engine [core-implementer, fable, medium]

(a) `shop/src/features/agent/engine/` (`intent.ts`, `rewrite.ts`, `index.ts`, `retrieve.ts`, `actions.ts`, `log.ts`),
tests beside them. (b) After 4d and 4e. (c) D13; Brief "Agents" rule. The retrieval result carries the rewritten
queries, the passages with scores and the final ranking. Tests: "gift for my father under 400 zł who cooks a lot" and
its Polish form parse to the same intent and rank a knife in the budget first; every action undoes; the action type has
no pay member. Verification: `npm test -- agent`.

### Step 8 (SWG-467): Component library page [core-implementer, fable, medium]

(a) `shop/src/pages/library/` (`routes.tsx`, `LibraryPage.tsx`, `TokenTables.tsx`, `SpecimenGrid.tsx`),
`src/i18n/*/library.ts`, `tests/library.test.ts`. (b) After 3a to 3k and 5b. (c) Page 34: every token family, every
specimen in every state and size, all three skins and both modes side by side, each component's `.md` note read as raw
text, and the `proposed` marks from `capabilities.ts`. Tests: every component file has a specimen and a note.
Verification: V.

### Step 9a (SWG-468): Home [core-implementer, fable, medium]

(a) `shop/src/pages/home/`, `src/i18n/*/home.ts`, `src/demo/states/home.ts`. (b) After 5b, 3g and 4d. (c) Page 1 as on
the canvas home board: hero, the four categories, "forged this week" with countdown and waitlist, personalised rows with
a visible reason and the way to change what is used, recently viewed, social proof. Tests: the drop's ended state; a row
hides when its data is empty. Verification: V.

### Step 9b (SWG-469): Listing and search [core-implementer, fable, medium]

(a) `shop/src/pages/catalog/` (listing, classic search, agentic search, the net-price catalogue route),
`src/i18n/*/catalog.ts`, `src/demo/states/catalog.ts`. (b) After 5b, 6, 7 and 4i. (c) Pages 2, 3 and 30 and agent
feature 1: filters, sorting, grid and list views; page 30 is its own route showing the listing in net prices; an intent
gives results with a one-line reason and the sources with the passage highlighted; with "Under the hood" on, the
rewriting, passages with scores and ranking. Tests: filters round-trip through the URL; an intent query takes the
agentic branch and a plain word the classic one. Verification: V.

### Step 9c (SWG-470): Product page core [core-implementer, fable, medium]

(a) `shop/src/pages/product/` (`routes.tsx`, page, buy box, delivery estimate, recommendations),
`src/i18n/*/product.ts`, `src/demo/states/product.ts`. (b) After 5b, 6, 3k and 4f. (c) Page 4 as on the canvas product
board: gallery and 3D viewer, variants, live stock with "3 left", out of stock and the refusal, delivery estimate,
recommendations with reasons, alerts for price drop and back in stock, wishlist. Tests: variant choice changes product
id, price and stock; adding past stock is refused with the stock marker event. Verification: V.

### Step 9d (SWG-471): Product page: reviews, questions and agent [core-implementer, fable, medium]

(a) `shop/src/pages/product/` (reviews with photos, Q&A, review summary, ask-the-agent, forge passport), dictionary and
picker additions in their own files. (b) After 9c and 7. (c) Page 4 and agent features 2 and 7: the answer appears in
place and highlights the spec row it came from; the summary's praise and complaints each cite reviews. Tests: an answer
names an existing spec row; every summary claim has at least one citation. Verification: V.

### Step 9e (SWG-472): Configurator and compare [core-implementer, fable, medium]

(a) `shop/src/pages/configure/`, `src/pages/compare/`, their dictionaries and picker states. (b) After 5b, 3k and 7. (c)
Pages 5 and 6 and agent feature 3: wood, finish and engraving previewed on the model with a live price; two or three
products compared, and the difference table the agent builds for a named criterion. Tests: configured price equals the
quote; a fourth product cannot be added to the comparison; the criterion picks the matching spec rows. Verification: V.

### Step 9f (SWG-473): Wishlist and cart [core-implementer, fable, medium]

(a) `shop/src/pages/wishlist/`, `src/pages/cart/` (lines, promo code, gift card, free-shipping progress, bundles), their
dictionaries and picker states. (b) After 5b, 3h and 4e. (c) Pages 7 and 8. Tests: promo and gift card change the
summary through the quote; free-shipping progress at, below and above the threshold; a bundle adds its lines.
Verification: V.

### Step 9g (SWG-474): Gift mode and the agent-built cart [core-implementer, fable, medium]

(a) `shop/src/pages/cart/gift/`, `src/pages/cart/agent/`, dictionary and picker additions in their own files. (b) After
9f and 7. (c) Page 8 and agent feature 4: wrap, message card, delivery date, another person's address, prices hidden,
group gift; the agent's cart as a diff accepted in one click and undone in one. Tests: gift mode hides every amount;
accept applies the diff and undo restores the cart exactly. Verification: V.

### Step 10a (SWG-475): Checkout: sign-in, address, delivery [core-implementer, fable, medium]

(a) `shop/src/pages/checkout/` (`routes.tsx`, sign in or guest, address, delivery method), `src/features/reservation/`
(countdown and rescue), dictionaries and picker states. (b) After 9f, 4f and 4g. (c) Pages 9 to 11 and agent feature 5:
starting checkout reserves and the calm countdown, fed by `expires_at`, shows on every checkout page; courier, a parcel
locker picked on the map, pickup; when the reservation nears its end or an item is gone the agent offers a substitute.
Tests: countdown from `expires_at` on the virtual clock; the rescue offer appears under the threshold and on a Conflict;
accepting the substitute keeps the order. Verification: V.

### Step 10b (SWG-476): Checkout: payment and the provider page [core-implementer, fable, medium]

(a) `shop/src/pages/checkout/payment/`, `src/pages/pay/`, dictionaries and picker states. (b) After 10a. (c) Pages 12
and 13; D11, D16. Tests: a second provider choice shows the Conflict in words; the provider page rejects a bad BLIK code
and a non-test card; returning does not mark the order paid. Verification: V.

### Step 10c (SWG-477): Checkout: confirming, confirmed, expired [core-implementer, fable, medium]

(a) `shop/src/pages/checkout/result/`, dictionaries and picker states. (b) After 10b. (c) Pages 14 to 16 as on the
canvas mobile board: confirming resolves by itself, with slow and failed variants, confirmed only after the simulated
verified event, reservation expired with the way back to a cart holding the same lines. Tests: the confirming state
machine for paid, slow and failed; expired offers the same lines again. Verification: V.

### Step 11a (SWG-478): Account basics [core-implementer, fable, medium]

(a) `shop/src/pages/account/` (sign in, register, password reset, overview and profile, addresses, notification
settings), dictionaries and picker states. (b) After 5b and 4g. (c) Pages 17 and 18. Tests: form validation in both
languages; an address edit shows in checkout. Verification: V.

### Step 11b (SWG-479): Order history and detail [core-implementer, fable, medium]

(a) `shop/src/pages/orders/` (`routes.tsx`, history, detail, tracking), dictionaries and picker states. (b) After 5b, 6
and 4h. (c) Pages 19 and 20: order detail in all six order states, all four shipment states and the four attention
cases with human wording (refund or wait, revived order, refund in progress, amount mismatch), the live timeline and
map, one-click reorder, the forge passport. Tests: each state and attention case renders its own wording; reorder
rebuilds the cart and reports a line that is out of stock. Verification: V.

### Step 11c (SWG-480): Returns and the after-purchase agent [core-implementer, fable, medium]

(a) `shop/src/pages/orders/returns/`, `src/pages/orders/agent/`, dictionary and picker additions in their own files.
(b) After 11b and 7. (c) Page 21 and agent feature 6: return request, refund status, the status explained in plain
language, the return as a guided conversation whose result is the same request the form makes. Tests: the conversation
and the form produce the same return; refund status follows the mock. Verification: V.

### Step 11d (SWG-481): Loyalty and gift cards [core-implementer, fable, medium]

(a) `shop/src/pages/loyalty/`, `src/pages/giftcards/`, dictionaries and picker states. (b) After 5b and 4e. (c) Pages 22
and 25. Tests: next-tier distance; a gift card balance after a partial use. Verification: V.

### Step 11e (SWG-482): Subscriptions, alerts and the care calendar [core-implementer, fable, medium]

(a) `shop/src/pages/subscriptions/`, `src/pages/alerts/`, `src/pages/care/`, dictionaries and picker states. (b) After
5b, 4d and 4e. (c) Pages 23 and 24 and D20's care calendar. Tests: pause, skip and cancel of a subscription; removing an
alert. Verification: V.

### Step 12a (SWG-483): Chat panel [core-implementer, fable, medium]

(a) `shop/src/features/agent/` (`slot.tsx`, `ChatPanel.tsx`, `commands.ts`), `src/i18n/*/agent.ts`. (b) After 5b and 7.
(c) Page 26 and agent feature 9: on every page; it changes filters, cart and navigation and lists each action with its
undo, never only a text bubble. Tests: "show knives under 300 zł" sets the filters in the URL; "add care oil" changes
the cart and undo removes it; a request to pay is refused in words. Verification: V.

### Step 12b (SWG-484): My agent [core-implementer, fable, medium]

(a) `shop/src/pages/agent/` (setup, budget and limits, approval requests, activity history), dictionary and picker
states. (b) After 5b and 4i. (c) Page 27 and agent feature 8. Tests: approve creates the order and reject does not; a
changed limit applies to the next request. Verification: V.

### Step 13a (SWG-485): B2B: company, users and approvals [core-implementer, fable, medium]

(a) `shop/src/pages/b2b/` (`routes.tsx`, company and users, approvals), dictionaries and picker states. (b) After 5b and
4i. (c) Pages 28 and 32; the B2B switch shows net prices everywhere through `Price`. Tests: the switch changes every
price presenter to net; a manager's approval releases the order. Verification: V.

### Step 13b (SWG-486): B2B: bulk order and invoices [core-implementer, fable, medium]

(a) `shop/src/pages/b2b/bulk/`, `src/pages/b2b/invoices/`, dictionary and picker additions in their own files. (b)
After 13a. (c) Pages 29 and 31. Tests: a pasted SKU list with an unknown SKU and one over stock reports both per line;
invoice totals in net, VAT and gross. Verification: V.

### Step 14 (SWG-487): Content pages [core-implementer, fable, medium]

(a) `shop/src/pages/content/` (about the forge, care guides, contact, FAQ, 404, maintenance), dictionaries and picker
states. (b) After 5b and 4d. (c) Page 33. Tests: contact form validation; maintenance replaces every route when its
picker state is on. Verification: V.

### Step 15a (SWG-488): State picker and coverage [core-implementer, fable, medium]

(a) `shop/src/demo/` (`StatePicker.tsx`, `required-states.ts`), `tests/states.test.ts`. (b) After every page step. (c)
Brief "Demo bar" and "Definition of done". `required-states.ts` lists every state the Brief names (each page's loading,
empty and error; every order and shipment state; the four edge cases; stock "3 left", out of stock and refusal;
reservation expired; payment slow and failed; the one-source split); the test fails on a missing one. Tests: coverage;
each state's setup leaves the mock in the state its label says. Verification: V.

### Step 15b (SWG-489): Play demo [core-implementer, fable, medium]

(a) `shop/src/demo/` (`Director.tsx`, `scenario.ts`), `tests/scenario.test.ts`. (b) After 15a. (c) Brief "Definition of
done": intent search, product, configure, cart, checkout, payment confirmation, ERP confirmation, shipment, delivered,
with "Under the hood" on, by acting on the real controls through their `data-demo` anchors, with pause, step and stop.
Tests: the scenario reaches "delivered" on the virtual clock; every anchor it names exists. Verification: V.

### Step 16a (SWG-490): Browser check: shop and checkout [main]

(a) No files. (b) After 15b. (c) `npm run build`, open the build through the `admin-mockups` server. Pages 1 to 16:
every route at 1440 and 390 px in Forge dark, English; every route in Polish at 1440 px; home, product, cart and
confirming in all three skins and both modes at both widths; console errors, overflow and layout shift are findings.
Findings go to the owner as a list with a diagnosed fix each.

### Step 16b (SWG-491): Browser check: account, agents, B2B, content, library [main]

(a) No files. (b) After 16a. (c) The same matrix for pages 17 to 34, with order detail, "My agent" and the library page
as the skin and mode samples.

### Step 16c (SWG-492): Browser check: demo bar, keyboard and Play demo [main]

(a) No files. (b) After 16b. (c) Every picker state opens; "Play demo" runs to delivered; a keyboard pass of home,
product, cart and checkout (order, focus visibility, overlays); reduced motion on; D19's unprovable list is filled with
what was seen.

### Step 17 (SWG-493): Documentation [docs-writer, sonnet, medium]

(a) `UILayout/shop-design-system/README.md` (structure, how to add a skin, accessibility), `UILayout/shop/README.md`
(how to run, the page map with routes from `routes.ts`, the list of anything missing or partial including D19's, the
proposed namespaces). (b) After 16c, against the landed code. Verification: every route and script the READMEs name
exists.

### Step 18 (SWG-494): Artifact copy [main]

(a) No repo files. (b) Last. (c) Publish the build as a private artifact and add its link card to the "KOVAN shop"
canvas.
