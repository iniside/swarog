# Large downloads, images, audio and video in the portal
Version: 3

Priority: next
Area: portal

## Context

Milestone "LoreHub 6: Asset previews", first of its plans: SWG-316, SWG-642 and the image part of SWG-256. Owner, 2026-12-22: "wwez kolejny element z roadmpy zrob plan i zacznij implementacje, masz moj approve z gory".
Research and measurements: `docs/research/2026-12-22-0540-portal-large-files-previews-summary.md`.

Outcome: any file of a repository can be downloaded from the portal, whatever its size; images show on the file page and in diffs, audio and video play on the file page.

Excluded: `.uasset` thumbnails, 3D models, formats browsers do not show (plans of their own), transcoding, thumbnails made on the server, Oodle.

### What exists

- Raw and Download read the whole file into memory, at most 1 MiB, and answer 501 past it. The same walker feeds the text page, the diffs and the languages bar's neighbours; it is not changed for them.
- Every response gets the one Content-Security-Policy of `security_headers`, which overwrites what a route sets.
- Visitors without a session read public repositories with a cached token per repository.

## Decisions

- **D1 Read through `StorageService.Get`**, not loreserver's HTTP route: a stalled reader there starves other readers of the whole server, damaged bytes go unnoticed, and it needs a second address.
- **D2 A streaming reader** beside `Lore::content`: fragments in order of offset, lists walked depth first, at most 4 MiB and 64 requests in flight for one download, beside up to 2 MiB of lists on the path being read (at most 8 of 256 KiB; a list with fragments still queued is never dropped, or a hostile file makes the reader fetch it over and over), asked for only as the client takes bytes and always drained into its buffer.
  Transfers use loreserver connections of their own, so that a stalled download never holds up the page reads. The timeout is 10 seconds per answer of loreserver, never while the client is the slow side.
  Each fragment (at most 256 KiB) is checked before it is sent: the hash is plain BLAKE3 of the decoded bytes, for a list of its raw bytes, without the context. An empty file (a zero hash) is answered without asking loreserver.
  A missing, damaged, undecodable or obliterated fragment, a lost loreserver and a timeout cut the response, so that the client sees an incomplete download, and are logged with repository and address. Every request, `HEAD` and a range included, reads the root and the first leaf before it answers;
  what they show (obliterated, Oodle, damaged, missing) is refused with the state page as today.
- **D3 Raw and Download** answer `Content-Length`, a strong ETag of the content address, `Accept-Ranges`, `HEAD` without a body, and one range; several ranges, or an `If-Range` that does not match, get the whole file, a range past the end 416. A range reads only the fragments it touches and the first leaf. Small files go the same way, and the 501 for size goes away.
  Raw is text when the first leaf is UTF-8 without NUL (a character cut at its end allowed), else octet-stream; a file that turns binary later is then served as `text/plain` with `nosniff`, which is accepted. `Cache-Control: private, no-cache`; `If-None-Match` answers 304, after the rights check.
- **D4 Limits.** 8 transfers at once for a user or a visitor's address (as `bucket_key`), 64 for the portal, of which visitors together get 32. Images up to 32 MiB on the media route have an allowance of their own, 48 for one reader and 128 for the portal, visitors 64 of them, and wait up to 30 seconds, so that a page of diffs does not break its own pictures.
  Any other transfer waits up to 10 seconds. At most 16 wait for one reader and 128 in the portal, counted for images and for the other transfers apart (images: 48 for one reader, so that a page of 40 loses none); past that and past the wait it is 503 with `Retry-After`. A transfer that moves less than 1 MiB in 60 seconds, or lasts over 6 hours (a visitor's 1 hour), is dropped. An image of the media route is dropped when it moves less than 64 KiB in 60 seconds or lasts over 10 minutes, since the pictures of one page share the reader's line. All of it at once holds about 1.2 GiB in the worst, hostile case (owner, 2026-12-22, in place of "under 1 GiB"). A range request counts while it runs. A stopping portal waits at most 30 seconds for transfers.
- **D5 Rights** are checked when a request starts, with the reader's own token or the visitor's; a transfer that runs is not cut by a sign-out. The address of a path is remembered for 60 seconds in a bounded map, by session or public client, repository, resolved revision and path; an entry of a user's own token never serves the public one or the other way round. So a player's ranges do not open the repository each time, and lost access shows up to 60 seconds later or when the cached token ends, as on other pages.
  Every hit still takes a valid token, which loreserver checks. Media links carry the resolved revision.
- **D6 Media route.** `/r/{id}/media/{path}` serves a file inline only when its extension and its first bytes both say PNG, JPEG, GIF, WebP, WAV, MP3, OGG, MP4 or WebM, with that type, `nosniff`, `Cross-Origin-Resource-Policy: same-origin` and a policy of its own: `default-src 'none'; sandbox`. Never SVG, HTML or PDF. Anything else is 415.
  `security_headers` keeps a policy a route has set, and only this route sets one.
- **D7 The file page** shows an image, or a player with `preload="metadata"`, at the viewed revision; without script, as every page. An image over 32 MiB and a file whose bytes do not match its name keep the "No preview" box with the reason and Download.
- **D8 Diffs** show the image before and after, side by side, on the revision, compare and Files changed pages, loaded only when scrolled to, at most 20 pairs a page, the same first 20 files the page already diffs; the rest link to the file. The page reads no content for a pair it shows as images. The page that opens a merge request (SWG-715) shows names only.

## Invariants

- No file content runs in the portal's origin: raw stays text or octet-stream, media keeps to the list of D6.
- Memory per transfer is bounded whatever the file, the client's speed and the shape of the fragment lists.
- A damaged or short file never looks like a complete one.
- A visitor reads only what the public client reads, and no error tells a private repository from a missing one.
- The text page, diffs and languages bar read as today.

## Steps

### Step 1 (SWG-728): Mockups [mockup-implementer, sonnet, medium]

`UILayout/portal`: `file-asset.html` or a page beside it for an image, audio, video, "No preview" with each reason, a large file with Download, and the busy page of D4; the before and after images in `revision.html`, `compare.html` and `merge-request-files.html` (added, deleted, changed, past the 20 pairs), the README table. The thumbnails and engine rows that later plans fill stay and are marked so in the README.

Done when the pages render in both themes and show D4, D7 and D8.

### Step 2 (SWG-729): The streaming reader [core-implementer, opus, medium]

D2 in `portal/src/lore` with its fake loreserver, no route yet. First a measurement on a stock local loreserver: throughput, memory of both sides, and whether a stalled `Get` starves other readers; if it does although the window is bounded, stop and report before building on it. CPU of the hashing is noted too.

Tests:

- One fragment, nested lists, holes, one fragment named by many windows, LZ4, Zstd, an empty file; the bytes equal those of `Lore::content` for files both read.
- Ranges on, across and inside fragment borders read only what they touch.
- A flipped byte, a missing fragment, a list that lies about offsets or nests too deep, an answer nobody asked for, loreserver gone: the stream ends with an error, never cleanly.
- A client that stops reading holds no more than the window; one that goes away ends the read at loreserver. With eight stalled transfers a page read answers as fast as with none.
- A list of 6,500 one-byte fragments keeps the request cap; an empty file.
- One run against a real loreserver with a file over 1 GB, kept as an ignored test.

Done when `verifyctl test` is green for `portal` and the measurement is on the task.

### Step 3 (SWG-730): Raw and Download [core-implementer, opus, medium]

D3, D4, D5, the file page's buttons, `docs/reference/lore-portal.md` (limits, reverse proxy buffering and timeouts). The graceful stop in `main.rs` has no bound today and gets D4's. Whether `scripts/lib/proxy.sh` needs a setting is checked here. Starts after SWG-685 is merged.

Tests: whole file, `HEAD`, each kind of range, `If-Range`, a changed file under the same branch; 304 with and without the right to read; the limits per user, per address behind the trusted proxy, for visitors and in total, the cap of those waiting, released after an error, a disconnect and a drop; a slow and a stalled client; a private repository for a visitor; a file name that would break a header.

Done when `verifyctl test` is green for `portal`.

### Step 4 (SWG-731): Images, audio and video on the file page [core-implementer, opus, medium]

D6 and D7. Starts after steps 1 and 3 are merged.

Tests: each type by right and wrong first bytes and extension, SVG and HTML under an image name, the headers of the media route and of every other route unchanged, a range of a video, the size limit, signed out on a public and a private repository, hostile names. A page with 40 images on a slow client loses none. By hand in Chrome and Firefox: that sandboxed media shows and seeks, and a video paused for two minutes goes on.

Done when `verifyctl test` is green for `portal` and the pages match the mockups.

### Step 5 (SWG-732): Images in diffs [core-implementer, sonnet, medium]

D8 on the three pages. Starts after step 4 and SWG-692 are merged; SWG-715 edits the same reference page, and whichever merges second takes main in first.

Tests: added, deleted, changed, renamed and unreadable images, the 20 pairs, a side past the size limit, both sides pinned to their revisions.

Done when `verifyctl test` is green for `portal` and the pages match the mockups.

### Step 6 (SWG-733): Deploy, live test, gates [main, opus, medium]

Waits for the combined run with the other plans of this night: a file over 1 GB downloaded and compared through Caddy on the host, a video played and sought, an image diff, `verifyctl --fast`.

Done when the owner has seen it on `lore.arcx.dev` and the run is green.
