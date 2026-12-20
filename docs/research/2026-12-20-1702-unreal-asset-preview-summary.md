# Unreal asset preview in the portal: research summary

Date: 2026-12-20

Status: research only. **Nothing is decided, planned or built.** Owner's idea (2026-12-20): preview Unreal assets in the
Lore portal with Unreal itself running in the browser (open a mesh, orbit it, see how it looks), with the engine part
easy to swap for a studio's custom engine version, since assets are versioned by engine version. The owner wants it
without cooking. Background: `docs/research/2026-12-20-1701-sourcelab-comparison-summary.md`.

## Facts

- **Unreal Engine 5.9** (released 2026-12-10 per trade press; Epic's release notes were not read) adds an experimental
  web target on WebAssembly and WebGPU: source build of the engine, mobile renderer, no Nanite, virtual shadow maps or
  hardware ray tracing, Chromium 133+, cross-origin isolation headers required.
- **Prior art:** SourceLab parses `.uasset` with the third-party `rust-uasset` crate compiled to WASM (tested on five
  engine versions, 4 MiB cap) and shows meshes in Three.js with geometry only. A custom engine version breaks such a
  parser; an engine-based viewer would not have that problem.
- Read in the local engine checkout `G:/UEMain` (branch `ue6-main`, commit `d24b0598`; 5.9 may differ in detail):
  - `Engine/Platforms/Wasm/Source/Runtime/Core/Public/WasmPlatformProperties.h`: `RequiresCookedData()` is true,
    `HasEditorOnlyData()` is false, and only the `Game` target is supported.
  - `Engine/Source/Runtime/Engine/Private/StaticMesh.cpp:1730`: render data is serialized only when `bCooked`.
    The source geometry (`FMeshDescriptionBulkData`, `Runtime/MeshDescription/Public/MeshDescription.h:1724-1863`) is
    under `WITH_EDITORONLY_DATA`.
  - `Runtime/Engine/Private/Materials/HLSLMaterialTranslator.h` (graph to HLSL) is under `WITH_EDITOR`, and
    `WebGPUShaderFormat.Build.cs` builds only for `Editor` and `Program` targets with editor-only data. A browser build
    has nothing to compile a material graph with.
  - `Programs/UnrealBuildTool/Configuration/Rules/TargetRules.cs:1336-1352`: `bBuildRequiresCookedData` and
    `bBuildWithEditorOnlyData` can be overridden per target, but the comment says only Windows honours the second.
  - `UEBuildWasm.cs`: the x64 editor can run WebRHI on native Dawn (`-PlatformRHI=Wasm`).
- Consequence: the repository holds uncooked editor packages, and the stock web runtime cannot load them. Blueprint
  graphs are editor-only data, so a runtime viewer never shows them whatever the route.

## Routes without a server-side cook

1. **Stock viewer plus our own loader.** A plugin reads the uncooked file itself, takes the source geometry and builds
   the mesh at runtime (`UStaticMesh::BuildFromMeshDescriptions`, `StaticMesh.h:1668`), and decodes textures from their
   source. Materials are approximate: a prebuilt PBR material in the viewer fed with the textures named by the material
   instance. Stays a plain plugin, so swapping for a custom engine stays easy.
2. **Viewer with editor-only data in WASM.** Force `WITH_EDITORONLY_DATA` on the Wasm platform and bring mesh building,
   texture building, the material translator and the shader compiler into the browser. Full fidelity, but it patches
   the engine itself, so every version and custom fork needs our patches: the opposite of an easy swap.
3. **Cook on the author's side.** An editor plugin cooks the one asset for Wasm at save or push and attaches the preview
   bundle to the revision. The author's editor already has the right engine version, the project's C++ classes and
   compiled shaders. The server cooks nothing and the viewer stays stock. An asset pushed without the plugin has no
   full preview.

Recommendation given to the owner: route 1 as the base (works for every file, gives the orbiting mesh at once), route 3
as the paid-for fidelity where a studio installs the plugin, route 2 not until Epic opens editor-only data on Wasm.

Rejected for now by the owner: a server-side headless editor that cooks per asset (needs the dependency closure, shader
compiles on a cold cache, and the project's C++ classes, so the pack would be per project).

## Open questions (a spike of route 1 on one static mesh settles the first two)

- Is `BuildFromMeshDescriptions` available in a build without the editor on this branch? The guards around the
  declaration were not read.
- How much own code does reading the editor-only sections take, given the engine's serializers for them are compiled
  out of the runtime build?
- Size and start time of a minimal WASM viewer; not measured.
- Epic's EULA: may we serve an engine build to other people's users, and does a studio have to host its own viewer?
  Not read.
- The viewer needs `wasm` in the CSP and cross-origin isolation, which the portal's CSP does not allow; likely a
  separate origin in a frame.
- The cheap fallback, the thumbnail the editor saves inside the `.uasset`, was not tried.
