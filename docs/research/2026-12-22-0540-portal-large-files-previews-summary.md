# Large files and previews in the portal

For the plans of milestone "LoreHub 6: Asset previews" (SWG-316, 642, 643, 256), 2026-12-22. A code read of `portal/src` and Lore v0.16.0, then a spike against a throwaway local stock loreserver 0.16.0 with tokens of a test issuer.

## Answer

The portal should stream large files through `StorageService.Get`, the call it already uses, in a bounded window. loreserver's HTTP content route does more for less code, but one reader that stops reading stalls the other large HTTP reads of the whole server.

## Today

- `Lore::content` (`portal/src/lore/content.rs`) reads a whole file into memory, at most 1 MiB, within one 10 second bound. It does not check a fragment's bytes against its hash. LZ4 and Zstd are decoded, Oodle is not.
- Raw and Download answer 501 past that. Nothing is previewed but text.
- `security_headers` (`portal/src/main.rs`) overwrites the Content-Security-Policy of every response, so a route cannot set a stricter one. Only sign-in has a limiter.

## The HTTP route, measured

`GET|HEAD /v1/repository/{id}/content/{hash}-{context}`, plain HTTP, on by default on `0.0.0.0:41339`.

| Question | Observed |
| --- | --- |
| 1.5 GB file | whole and correct in 9 to 12 s, peak memory of loreserver 1.33 GiB; eight at once 2.5 GiB |
| Ranges, `HEAD` | one range and suffixes correct, under 70 ms; several ranges or `If-Range` answer the whole file; no ETag, no content type |
| Tokens | any grant that names the repository; expired, foreign and none refused |
| A reader that stops | the server holds 1.2 GiB; a 1 MiB range elsewhere got nothing in 20 s. Streamed reads share one budget (`LORE_FRAGMENT_BUDGET_MIB`, 1 GiB) |
| Fragment missing | the response is cut |
| Fragment damaged in the store | 200, full length, wrong bytes, no warning |

It would also need a second address in the installer and TLS in front of a remote server.

## Previews

- Browsers show PNG, JPEG, GIF and WebP, and play WAV, MP3, OGG, MP4 and WebM. TGA, DDS, EXR, PSD and TIFF need a conversion; TGA alone could be decoded in the browser.
- An uncooked `.uasset` can carry a small editor thumbnail (PNG or JPEG) that the package's thumbnail table points to; it needs no Unreal. SourceLab reads it, under GPL-3, so its code is not a source for ours. Whether our own assets carry one was not checked.
- glTF, GLB and OBJ: three.js (MIT) covers all three. Files beside the model must be resolved inside the repository at the same revision. Draco, meshopt and KTX2 need WASM and a looser policy; leave them out at first.
- The engine rows of the mockups (actors, lights, sublevels) belong to milestone 7.

## Order

1. Large downloads, then images, audio and video (one plan).
2. Thumbnails of `.uasset`.
3. The 3D viewer.
4. TGA and other formats, after a look at how often they occur.

## Not checked

Throughput and behaviour of `Get` under slow readers, and whether it shares the budget above; the live host's loreserver settings; browsers with sandboxed media; tokens minted by Swarog; library sizes.
