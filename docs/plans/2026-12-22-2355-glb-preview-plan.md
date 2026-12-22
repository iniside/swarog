# 3D preview of GLB files
Version: 1

Priority: next
Area: lore

## Context

Milestone "LoreHub 6: Asset previews", SWG-643. Owner: "na portalu mozesz wwiesz otworzyc mesh, obracac go, zobaczyc jak wyglda"; 2026-12-22: "czesc moich projektow w rust uzywwa formatu glb i na tym bede testowac preview assetow 3d niedlugo [...] i zajmiemy sie tym po planie".

Outcome: the file page of a `.glb` shows the model with its materials, and you can orbit, zoom and reset it.

Excluded: `.gltf` with files beside it and OBJ (SWG-643 stays open for them), a 3D before and after in diffs, playing animations, Draco, meshopt and KTX2, Unreal assets (milestone 7), any preview made on the server.

Research: `docs/research/2026-12-22-2350-portal-3d-preview-summary.md`.

## Decisions

- **D1 The media route serves GLB** like audio and video: same access check at the viewed revision, ranges, visitors. Extension and first bytes must both say GLB. The server does not look inside the model.
- **D2 The viewer is one script of our own** on three.js 0.187.0, the shop's version, without React. Source and built file are both in the repository, because the host builds the portal with cargo only. The built file carries a hash of its sources and versions, and a portal test fails when they no longer match. Its address changes with its content, so browsers keep it; it is sent compressed. The licence text goes with it. Only the page of a `.glb` loads it.
- **D3 The page policy stays as it is.** Textures are decoded from the bytes, without `blob:` addresses.
- **D4 Header first.** The viewer reads the front of the file by range and shows the triangle count before it fetches the rest. Up to 10 MiB the model then loads by itself; above that a button "Load 3D preview" says size and triangles.
- **D5 Limits.** Up to 128 MiB and 2 million triangles: loads as in D4. Up to 512 MiB and 12 million: a warning that it may be slow or run out of memory, and "Load anyway". Above: a message with the numbers, and Download. The numbers are constants in one place, checked in step 3 on the owner's files.
- **D6 A file is checked before the loader sees it**: valid chunks, JSON of at most 4 MiB, every accessor and view inside its buffer, no address of another file, caps on nodes, depth, draw calls, lights, instances, images and their pixels, no cycle. A required extension we do not support is refused by name. The loader gets no way to fetch anything.
- **D7 The view**: neutral light, the file's own materials and lights, framed to the model, in both themes. Mouse, touch and keyboard; a reset button. It draws only when something changes. Animated models stand still in their rest pose and the page says so.
- **D8 Without script, without WebGL or after an error** the page keeps today's "No preview" box with the reason and Download. Leaving the page stops the download.

## Invariants

- A model never makes the browser ask any address except the media address of that file at that revision.
- Nothing is allocated from a number in the file that was not checked against the file's size.
- No refusal is silent: a missing texture or a refused file says why.
- The other kinds of files look and work as today.

## Steps

### Step 1 (SWG-814): Mockup [mockup-implementer, sonnet, medium]

`UILayout/portal/file-media.html` and the README row: the model shown, reading the header, the button with size and triangles, loading with progress, "Load anyway", too large, refused (compression, another file, damaged), no WebGL, an animated model.

Done when the page renders in both themes and shows D4, D5, D7 and D8.

### Step 2 (SWG-815): Check a GLB before it is loaded [core-implementer, opus, medium]

The viewer's source folder in `portal/`, its pinned build, the hash test of D2 and the part of the script that reads and checks the header (D4, D5, D6), without drawing.

Tests, run with Node: every refusal of D6 with a file made for it, a count larger than the file, a mesh used by many nodes, a cycle, the limits of D5 on both sides, the files of the owner by their headers; the portal's hash test fails on a changed source.

Done when the Node tests and `verifyctl test` for `portal` are green.

### Step 3 (SWG-816): Draw the model [core-implementer, opus, medium]

The scene of D3, D7 and D8 and a check in headless Chrome under the portal's real page policy: a textured GLB draws its texture's colours, a hostile one draws nothing and asks no other address. Measure memory and time on capital-ships and the three scans and correct the numbers of D5 if they are wrong. Starts after step 2 is merged.

Done when the browser check is green and the measurements are in the merge request.

### Step 4 (SWG-817): GLB on the file page [core-implementer, sonnet, medium]

D1, D8, the asset route of D2 with its cache and compression, the page of step 1, `docs/reference/lore-portal.md`. Starts after steps 1 and 3 are merged.

Tests: a real and a false `.glb`, ranges, a private repository, a visitor, the script only on this page, the page policy unchanged, the page without script.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 5 (SWG-818): Deploy, live test, gates [main, opus, medium]

A repository on the host with files of the owner's projects, small ones, capital-ships and one scan. Then `verifyctl --fast`.

Done when the owner has turned a model on `lore.arcx.dev` and the run is green.
