# Storefront on the real API: public catalogue and the first live KOVAN pages
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-21, after a recommendation to start the Shop roadmap with one plan for SWG-573 and a trimmed SWG-577
("lista i strona produktu na obecnych, ubogich danych"): "dobra zaczynamy".

Outcome: a visitor who is not signed in opens the KOVAN shop served by the monolith, sees the products that are really in
`store` (fed by the fake ERP or Odoo) with their price and stock, and opens one. Nothing on those pages is mock data.

Excluded, each with its own Shop item: families, variants, categories and attributes (SWG-574), price history (SWG-575),
the wider Odoo sync (SWG-576), images and 3D (SWG-590), server-side filters and search (SWG-591), sign-in (SWG-578), cart
and checkout (SWG-595). Also: a split or public-host deployment of the frontend, and any change to the mock demo's looks
or behaviour. SWG-577 stays open after this plan for the home, search, configurator and compare pages.

### What exists

- `Storefront::list_products` and `get_product` (`api/store/api/src/lib.rs`) are `auth = "user"`, but the identity is only
  checked for presence (`modules/store/src/catalog.rs`): the answer does not depend on the caller.
- The gateway asks for `X-Api-Key` on every op, `auth = "none"` included. The dev seed has `dev-key-client`, whose role
  reaches nearly every user op (`modules/apikeys/src/lib.rs`).
- `demos/shop` serves one embedded page at `GET /shop` that walks the whole purchase. It is monolith-only.
- `UILayout/shop` (KOVAN) is a Vite and React app with hash routes and relative asset paths, so it runs under any URL
  prefix. Its pages call `src/api/*.ts`, but the header, filters, listing, product page and buy box also import the mock
  seed directly. `dist/` is ignored by git and Lore, and the Rust build has no Node step.

### Why not extend something else

- **Public twins, as `review` and `tracker` have.** Their public answer differs from the signed-in one (visibility, blanked
  user ids). Here it would be identical, so twins would be a second rail for one behaviour.
- **`demos/webui`** is the accounts demo; the shop already has its own demo module, which this plan extends.
- **A gateway passthrough or CORS** is needed only when the frontend has its own host. Same origin needs neither.

## Decisions

- **D1 The two catalogue reads become public in place.** `list_products` and `get_product` change to `auth = "none"` and lose
  the `Identity` parameter. Paths, method names, bodies and answers stay, so `demos/shop` keeps working. It is a breaking
  change of the Rust contract with no data migration. The other `Storefront` ops stay `auth = "user"`.
- **D2 A narrow browser key.** The key in a browser is public, so its role is the limit. The dev seed gains role
  `dev-storefront` and key `dev-key-storefront`, allowed exactly `store.listProducts` and `store.getProduct`. Later
  milestones add their ops to it. A real host makes its role and key in the API keys admin page.
  Accepted with D1: anyone with the browser key can read a product's `source` and `external_ref` (the ERP's product code),
  and a retired or not yet released product whose random id they know.
- **D3 Same origin, served by `demos/shop` at `/kovan/`.** `cmd/server` reads `SHOP_APP_DIR` (the built app's directory) and
  `SHOP_APP_API_KEY` and passes them to the module. The files are read from disk, so a Rust build needs no Node. Without
  `SHOP_APP_DIR` the route does not exist; with it, a missing directory or key fails startup. `GET /kovan/config.json`
  answers the API key, and `/kovan` redirects to `/kovan/`.
- **D4 The app stays in `UILayout/shop` with two builds.** `npm run build` is today's mock demo. `npm run build:live` writes
  `dist-live/` with its own entry, router and shell: listing at `/` and `/products`, product at `/product/:id`, and 404. The
  mode is fixed at build time: a live build whose config or API fails shows an error and never falls back to mock data.
- **D5 Missing data is absent, not invented.** The live pages have their own narrow product type with only what
  `ProductView` carries; the mock's `Family` contract does not change. The title and description serve both languages. Parts
  for data the store lacks (category, VAT rate, rating, reviews, specs, care, badge) are not drawn. The picture is a new
  neutral shape in the design system, since today's seven are product silhouettes.
- **D6 No buying yet.** The live pages show price and stock but no cart, wishlist, assistant, demo bar or "Under the hood".
  A product read by id says it is not on sale when its offer is inactive or outside its sale window: `offer.active` does not
  cover the window, only the list query does.
- **D7 Filters that the data supports.** The live listing has price, in stock and sorting by price, applied in the browser
  over all pages of `list_products`. That is fine for a demo catalogue; SWG-591 moves it to the server.
- **D8 `/shop` stays until SWG-595.** It is the only page that can buy. SWG-595 connects KOVAN's checkout and deletes it.

## Invariants

1. A request with a valid API key and no bearer reads the list and one product, in the monolith and in the split; without
   a key it is 401.
2. `dev-key-storefront` is refused with 403 on every other op.
3. The live bundle contains no module of `src/api/mock/`; a test on the module graph fails when one gets in.
4. Money stays in integer minor units from the API to the formatter, in the offer's own currency.
5. The file route never serves a path outside `SHOP_APP_DIR`.

## Steps

### Step 1 (SWG-657): Public catalogue reads and the narrow storefront key [core-implementer, opus, medium]

D1 and D2: the contract, `modules/store`, the dev seed and its tests, the regenerated
`opscatalog` (`cargo run -p opscatalog-gen`) and the auth line in `docs/reference/shop.md`. Tests: both reads answer without an identity, a retired product still reads inactive, the checkout ops still refuse a
missing identity, and the storefront role holds exactly the two ops.

Done when the `store`, `storeapi`, `apikeys` and `opscatalog-gen` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-658): Serve the built app from demos/shop [core-implementer, sonnet, medium]

D3: the `/kovan/` files and `config.json`, the two variables in `cmd/server`, `.env.example` and
`docs/reference/shop.md`, and their pass-through in the dev launcher. Tests, on a temporary directory: the index and an
asset with their content types, the redirect, 404 for an unknown file, refusal of a path that climbs out, no route when unset, and
startup failure for a missing directory or key.

Done when the `shop` and `server` tests pass and `/shop` is unchanged.

### Step 3 (SWG-659): Free the shared app parts from the mock data [core-implementer, sonnet, medium]

No visible change. `ApiError` moves out of `src/api/mock/`, the pure helpers (`fold`, price and stock) move to files with no
mock import, and the card and the price, stock and sort filters take plain props. The money formatter takes the currency;
the mock passes PLN. The design system gains the neutral shape.

Done when typecheck, `npm test` (with a formatter case in another currency) and the mock build pass and the demo's home,
listing and product pages look the same in a browser.

### Step 4 (SWG-660): Live build of the app with the listing [core-implementer, sonnet, medium]

D4, D5 and D7: the live entry, router and shell, the HTTP client (config, key, errors mapped to the `ApiError` kinds), the
mapping from `ProductView`, and the listing with its loading, empty and error states. A Vite dev proxy to the
gateway serves development. Also the ignore rules for `dist-live/` in `.gitignore` and `.loreignore`, and the README.
Tests: the mapping, paging until `next_cursor` is empty, error mapping, and invariant 3.

Done when typecheck, `npm test` and both builds pass and the listing shows, in a browser,
products added on the fake ERP's admin page and synced (it starts empty).

### Step 5 (SWG-661): Live product page [core-implementer, sonnet, medium]

D5 and D6: the product page from real data: title, description, price, stock, the not-on-sale state, and 404 for an
unknown id. Tests: inactive, before and after the sale window. The mock demo keeps its pages. After the merge the main session starts the monolith with the fake ERP for the owner's live test.

Done when typecheck, `npm test` and both builds pass and a product opens from the listing in a browser, signed out.

### Step 6 (SWG-662): Split proof and goldens, after the owner's live test [test-author, opus, medium]

A `splitproof` check through gateway-svc for invariants 1 and 2, with the 401 and 403 cases. Bless the public-api and
contract goldens for D1 only. Run splitproof and the full verify once.

Done when both are green.
