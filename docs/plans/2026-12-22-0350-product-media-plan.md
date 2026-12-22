# Product media: images and 3D models from the feed to the page
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-22: "narazie jak konczysz plan czy cos z roadmapy zaczynaj kolejny po prostu. a potem zrobimy jeden zbiorczy
test wszystkiego". This is SWG-590, the next Shop item after product families (SWG-574), whose types and pages it builds on.
The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a product that has pictures shows them on its card and in its gallery, with alt text in the page's language, and one
that has a 3D model can be turned around. A product with neither keeps the neutral shape.

Excluded: operator upload in the admin (SWG-694), images from Odoo (SWG-576), resizing and
thumbnails (SWG-695), video, the configurator, pictures in email.

### What exists

- `ImageSlot` and the gallery draw silhouettes and take no image address. The 3D viewer loads glTF and replaces every
  material by the chosen wood and finish.
- `store` serves its own HTTP routes for webhooks and the fake payment page; in the split the gateway forwards those prefixes
  to `STORE_HTTP_ADDR`. They need no API key, so an `<img>` can use such a route.
- The edge's `MAX_FRAME` is 16 MiB and the gateway limits each address to 20 requests a second with a burst of 40.

### Why not extend something else

- **`storage`** holds a user's private JSON objects of at most 128 KiB.
- **A directory on disk** is a second thing to back up and is lost when `store-svc` moves. One shared Postgres is the
  decided model.
- **Links to the ERP's own images** would send the shopper to a third party, with no control of type or lifetime.

## Decisions

- **D1 Bytes in Postgres, once each.** New tables in schema `store`: a file by its SHA-256, and links from a product to files
  with position, kind and alt text per language. New tables only.
- **D2 Media belong to a product.** A variant has its own list. A family's card takes the first image of its first variant
  that has one, in the order the family read gives. The same file on ten variants is stored once.
- **D3 The feed sends media apart from the catalogue, in two retry-safe calls.** One replaces a product's list by hashes and
  alt texts in one transaction; when the store lacks a hash it changes nothing and answers which are missing. The other
  uploads one file as a base64 string, which at 8 MiB fits one frame. The feeder uploads what is missing and repeats the
  first call, so an unchanged picture is never sent twice. An uploaded file nobody links yet is legal.
- **D3a Deleting unlinked files.** The sweep the store already runs deletes a file no product links, after a grace period
  counted from its last upload or unlink. Links reference files by foreign key; the sweep locks candidates, skipping locked
  ones, and checks for links again in a second statement. A link that loses to the sweep is answered as missing.
- **D3b Media never hold up the catalogue.** The ERP sync handles media after products, stock, retirements and pickings, under
  its own claim and time budget. The adapter lists hashes and fetches bytes one file at a time. A failed or timed-out media
  call neither fails the pass nor extends the catalogue's claim.
- **D4 The bytes decide the type.** PNG, JPEG, WebP and self-contained GLB, recognised by content; anything else is refused,
  SVG included, because the shop shares its origin with the admin. A GLB that points at an outside address is refused.
  At most 2 MiB per image, 8 MiB per model, 8 images and one model per product.
- **D5 A public route by hash.** `GET /store/media/{sha256}` answers the stored type with `nosniff`, a content policy that
  runs nothing, an ETag and one year of immutable caching. The hash is an address, not a secret. The gateway forwards the
  prefix like the webhooks one.
- **D6 Reads carry addresses, not bytes.** Families give the card image; the full family gives every variant's list.
- **D7 The page asks for few files.** Images off screen load lazily and the model only when the shopper opens the 3D view, so
  a normal scroll stays inside the gateway's limit; an image that fails is tried again after a delay before the neutral
  shape replaces it. No `three` code loads before the 3D view opens.
- **D8 A real model keeps its own materials.** Recolouring stays with the mock's procedural models. While a real model loads or
  when it fails, the page shows the product's picture, never a procedural stand-in.

### Chosen without the owner

No upload form in this plan. The demo's pictures are renders of the design system's own 3D models, named as renders in the
alt text, because the KOVAN brief forbids fake photos.

## Invariants

1. The route answers only bytes the store accepted, under the type it recognised, whatever the feeder declared.
2. A file linked by any product is never deleted, also when a link is added while the sweep runs.
3. A replace call that fails changes no link, and no media failure or timeout stops the sync of products and stock.
4. A product without media reads and looks as before.

## Steps

### Step 1 (SWG-696): Files in the store: upload, recognition and sweep [core-implementer, opus, medium]

D1, D3 (upload), D3a and D4: the file and link tables, the upload call and the sweep. Tests: each type and each refusal, the
largest single file against the frame limit, a repeated upload, the grace period, and invariant 2 with a link added by SQL
against a running sweep.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-697): Media lists and family reads [core-implementer, opus, medium]

D2, D3 (replace) and D6. Tests: missing hashes change nothing, the same file on two products, invariants 3 (store side) and 4,
and a replace against a running sweep.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-698): The public media route in both topologies [core-implementer, opus, medium]

D5: the route, the gateway prefix and `docs/reference/shop.md`. Tests: headers, a conditional request, an unknown and a
malformed hash, and that the gateway forwards this prefix and nothing beside it.

Done when the `store`, `gateway` and `gateway-svc` tests and `archcheck` pass.

### Step 4 (SWG-699): Demo media through the fake ERP [core-implementer, sonnet, medium]

A script in `UILayout/shop` renders the demo products to small WebP files, which are committed with one GLB. The fake ERP's
demo button loads them, and the sync sends them as D3b says, skipping what the store has. The adapter lists an opaque version
key per file, not its SHA-256, because Odoo only tells its own checksum (odoo-catalogue plan, D8); for the fake ERP the key may
be the hash itself.

Done when the `erp` tests pass, among them one bad file that leaves the rest syncing and a hung media call
after which the next stock sync still runs, and a second sync sends no bytes.

### Step 5 (SWG-700): Pictures and the 3D view in the live app [core-implementer, sonnet, medium]

D7 and D8: `ImageSlot` with an image and the neutral shape as its fallback, also when loading fails; the gallery per variant;
the 3D view loaded on demand, with the pictures left in place when the model or WebGL fails. The mock demo looks as before.

Done when typecheck, `npm test` and both builds pass and the demo catalogue shows its pictures and model in a browser, also
after a fast scroll through a listing of over 100 cards.

### Step 6 (SWG-701): Split proof and goldens [test-author, opus, medium]

A `splitproof` check that a fake ERP image is served through gateway-svc. Goldens for this plan. Part of the owner's
shared test run at the end.

Done when splitproof and the full verify are green.
