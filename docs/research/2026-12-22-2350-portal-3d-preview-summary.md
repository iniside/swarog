# 3D preview of GLB files in the portal

Date: 2026-12-22. For SWG-643. Code read at `7bcfec7b`; nothing was run in a browser.

## The owner's files

Measured on the headers of the `.glb` files under `G:/Projects`:

| Files | Largest | Triangles |
|---|---|---|
| box-krasher (animated) | 0.5 MB | 4,949 |
| arkanoid (3 of 9 animated) | 1.6 MB | 3,624 |
| Conflict | 2.2 MB | 34,644 |
| capital-ships | 90.8 MB | 645,659 |
| mmo scans: dragon, statuette, lucy | 202, 280 and 786 MB | 7.2, 10 and 28 million |

None uses Draco, meshopt or KTX2 and none names a file outside itself. Extensions seen: `KHR_materials_emissive_strength`, `KHR_materials_unlit`, `KHR_texture_transform`, `KHR_lights_punctual`, `KHR_materials_clearcoat`.

## What the portal has

- The media route (`portal/src/browse_transfer.rs:96`) checks access at the viewed revision and answers ranges, ETag and visitors. The type comes from extension and first bytes (`portal/src/media.rs:59`, `:75`); GLB is unknown there and gets 415.
- The template's last branch draws `<video>` for every other kind (`portal/src/templates/file-asset.html`), so a model needs a branch of its own.
- The page policy is `default-src 'self'; script-src 'self'; img-src 'self' https:` (`portal/src/main.rs:515`). three.js reads textures inside a GLB through a `blob:` address, which this policy blocks, and the loader hides the error: the model would appear without textures. Decoding the bytes directly avoids it.
- The only script is the hand-written `boot.js`; the host builds the portal with cargo and no Node. `/assets/*` sends no cache header.
- The shop's viewer (`UILayout/shop-design-system/src/three`, three 0.187.0) is tied to React. Its framing, disposal and room lighting are worth copying. Its built scene file is 599 KB, 159 KB compressed.
- `UILayout/shop/tools/demo-media/render.mjs` already drives headless Chrome with software WebGL.

## Untrusted files

`GLTFLoader` allocates memory for an accessor from its count without a check, follows addresses to other files, decodes images at full size, has no limit on nodes and only logs an unknown required extension. All of it can be checked from the JSON at the front of the file before the loader runs.

The loader holds the file, a copy of the binary part and a copy of each buffer view: about three times the file size plus the graphics card's copy (estimate).

## Not checked

Rendering, memory and frame rate; the policy in a live browser; Safari and phones.
