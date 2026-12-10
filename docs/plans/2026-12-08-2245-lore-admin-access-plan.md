# Lore admin access: Add User / Add Repository with names, no typed IDs

Status: done (approved 2026-12-09, Q1–Q5 as recommended; Step 8 checked live by the owner, fixes landed, closed 2026-12-10)

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (admin side of repository access; the
anonymous-browsing stage, roadmap Step 12b, is a later plan).

## Context

**Requested outcome (owner, 2026-12-08):** "admin portal, ktorego da sie uzywac i portal lore. na ktoryms etapie
musimy tez dodac mozliwosc przegldania rezpozytoriow bez logowwania". On the flow: "Kilkam na repoztorium. Klikam Add
User. Wybieram user a listy. Daje mu uprawnienia. Koniec. Drugie wejscie. WWchodze na profil uzytkownwika. Kilka
repositories. Pokazuje mi liste jego repozytoriow. Kilkam przcisk Add Repostiory (czyli dodaje uzytkownwika do
repozytorium a nie tworzy nowe)." and "narazie w panelu admina". After using the live admin: "rola globalna
wlasciwie nie jest do niczego potrzebne. … nie powinno byc miejsc gdzie trzeba recznie ID czegos wpisywac. …
Respotiories -> Arcgame -> EditOverrides. W praktyce ta strona nic nie mowi. Ani ktorego repozytorium dotyczy ani nic
konkretnego. co to jes tResource ? Duzo liter."

**Owner decisions (2026-12-08, memory `lore-admin-access-ux-decisions`):**
1. Access is per repository only; no global Lore role anywhere in the Lore UI.
2. Two flows: repository page → Access → **Add User** (pick from a list, pick a role); player profile →
   **Repositories** tab (their repos) → **Add Repository** (adds the player to an existing repo).
3. No typed IDs: pickers search by name; tables show repository names and player/client names, never hex ids or
   `c_…` ids.
4. Order: this plan (admin access), then anonymous browsing of public repos, then the rest of the portal.
5. Recommendations stated to the owner and not objected to: preset roles Viewer / Developer / Lead / Admin; a
   searchable picker; a public/private toggle on the repo page in the later anonymous-browsing stage.

**Exclusions:** anonymous browsing and the public/private toggle (later plan, Q4); the Lore portal (`portal/`);
the authz `Access control` page itself (stays as the expert view; only lore's link to it goes); a global-role UI;
loreserver changes; Hetzner cleanup; the C# client; weles.

### Overlap (why extend, not build)

- **authz `Access control` page** (`modules/authz/src/admin.rs`): Roles/Global/Grants/Effective tabs per kind,
  grant form `set_grant` (`:326`, form `:977`, string fields `:853-866`, `prepare` `:1189`). It is generic over
  kinds and knows nothing of repository names or the owner's flow, so it cannot become the repo page. Lore's
  Access tab today is read-only (`modules/lore/src/admin.rs:1272-1333`) and links there through "Edit
  overrides" (`:1360-1380`, `overrides_link` `:1431`). We extend lore's own tab with writes through the existing
  `AuthzWrite` contract instead of making authz lore-aware.
- **`Provider::search` + `GET /admin/_search?q=&kind=`** (`core/admin/src/routes/handlers.rs:549-578`,
  `core/admin/src/engine/search.rs:31`): accounts already answers kind `player`
  (`modules/accounts/src/admin.rs:1582-1593`), lore kind `repository` (`modules/lore/src/admin.rs:719-727`). The
  picker reuses this; no new search seam.
- **`FieldKind::Ref(kind)`** (`core/controlplane/src/form.rs:70-87`) exists but renders as a plain text box
  (`core/admin/src/render/form.rs:115-138`, template `primitives.html.tmpl:297`). Making it a search combobox
  serves every `Ref` field (today wallet and the admin goldens), not just lore's.
- **Player tabs by kind string**: characters (`modules/characters/src/admin.rs:23,238`), wallet (`:39`), groups
  (`:25`) contribute tabs to the `player` entity. Lore's Repositories tab follows the same pattern.
- **Names in cells**: `Cell.label = EntityRef{kind:"player"}` resolved by `core/admin/src/engine/labels.rs` and the
  accounts `EntityLabel` (`modules/accounts/src/admin.rs:873,1457`). Service clients have no label today; an
  accounts label for kind `oidc_client` (`modules/accounts/src/admin.rs:71`) closes that.

### Verified facts the plan rests on

- authz contracts (`api/authz/api/src/lib.rs`): `#[rpc(prefix = "authz")]` traits `AuthzCatalog` (`:279`,
  `declare_kind` `:288`), `AuthzWrite` (`:325`, `grant` `:335`, `revoke` `:346`), `AuthzQuery` (`:378`,
  `holders` `:406`). Wire stubs are generated (`api/authz/rpc/src/lib.rs:14-16`), so a new trait method needs no
  hand-written stub. Role editing is `Service`-only, not on the wire (`.claude/rules/domain-modules.md` authz).
- `declare_kind` creates only `creator` (`modules/authz/src/service.rs:909-941`). `Service::create_role`
  (`:518-537`) answers ROLE_EXISTS on a repeat; the store insert is `ON CONFLICT DO NOTHING`
  (`modules/authz/src/store.rs:239`). `Service::roles_of_kind` (`service.rs:780`, store `:894`) lists roles.
  `grants_principal_idx` exists (`modules/authz/src/lib.rs:182-184`).
- Implementors of the three traits that a new method breaks: `modules/authz/src/service.rs:908,1000,1028`;
  `api/authz/rpc/src/tests.rs:21,39`; `modules/review/src/tests.rs:128`, `modules/review/src/conformance.rs:39`;
  `modules/lore/src/conformance.rs:91`, `modules/lore/src/tests.rs:81,105,119,152,171,699,737`,
  `modules/lore/src/tests/admin.rs:1581`; `modules/accounts/src/tests/exchange.rs:110`.
- `LoreAdmin` holds only `AuthzQuery` (`modules/lore/src/admin.rs:205-232`, built at `modules/lore/src/lib.rs:304`);
  `AuthzWrite` is resolved at `lib.rs:248` and held by `Service` (`service.rs:97`); `accountsapi::Directory` at
  `lib.rs:251`. `invoke` calls `self.lore()?` before dispatch (`admin.rs:2320`), so a grant action placed after it
  is Unavailable whenever loreserver is not configured.
- `prepare: true` on a `PanelTool` action is an existing pattern (`modules/apikeys/src/admin.rs:839-842`); a
  form mode may not be `prepare` (`core/controlplane/src/form.rs:291`), so the add forms are plain prepared
  `Then::Form`s without modes.
- Lore registers repos through `register` (`modules/lore/src/service.rs:119`, creator grant `:286`); repos made
  with the Lore CLI against this Swarog appear in the admin without help. Discovering repos Swarog never saw is not
  possible over `RepositoryList` in UserService catalog mode: loreserver forwards that call back to Swarog's
  registry (`G:/References/lore/lore-server/src/authnz/repository_catalog.rs:310-337`). See Q3.

## Owner questions (blocking; recommendation first)

- **Q1 Preset roles.** Recommended: **viewer** = read, presign; **developer** = read, presign, write; **lead** =
  developer + push-protected; **admin** = lead + owner, admin, migrate, obliterate. `creator` stays the role
  `register` gives (full catalog). Role names are lowercase (authz `check_name`); the admin shows them with a
  capital first letter, and `creator` as "Admin (creator)".
- **Q2 Redeclaration.** Recommended: lore declares the four roles on every boot **only when absent**, so an operator's
  later edit of a role on the authz page survives a restart. A deleted declared role is re-added at the next boot;
  accepted 2026-12-09.
- **Q3 Repos Swarog has never seen.** Recommended: **skip**; the "auto-detect" promised earlier is not feasible in
  the current catalog mode, and new repos register themselves. Alternatives: switch loreserver to the Baseline
  catalog (changes what end users see), or an "Adopt repository" action taking a Lore repo id (a typed id, against
  decision 3).
- **Q4 Public/private toggle.** Recommended: **not in this plan**; it lands with anonymous browsing.
- **Q5 Who may create repositories.** `register` needs `create-repo`, which only a global role can hold; that is
  the one thing the global role still does. Recommended: a **"Can create repositories"** switch on the player's
  Repositories tab, setting or clearing a global role `repo-creator` (only `create-repo`, declared by lore like the
  presets). Any other global role set on the authz expert page is still honoured but not shown in the Lore views.

## Steps

### Step 1a: authz `declare_roles` and `roles` [opus core-implementer]

(a) `api/authz/api/src/lib.rs`: `AuthzCatalog::declare_roles(kind: String, owner: String, roles: Vec<RoleDecl>)
-> Result<(), Error>` (`#[retry_safe]`, `RoleDecl { name: String, actions: Vec<String> }`): inserts each role only
when absent (Q2); undeclared kind NotFound UNKNOWN_KIND, another owner Conflict KIND_OWNED_ELSEWHERE, a name failing
`check_name` or an action outside the catalog Invalid. `AuthzQuery::roles(kind) -> Result<Vec<RoleInfo>, Error>`
(`RoleInfo { name, actions }`, actions filtered by the current catalog, name order). Impls in
`modules/authz/src/{service.rs,store.rs}`. Every implementor listed under Verified facts gets both methods. Public-api
baseline `docs/reference/public-api-baseline/authzapi.txt` re-blessed; `tools/conformance/src/policy.rs` gets one
row per new op and field with its CapCase, as the `authz.declareKind` and `authz.grant` rows have (`:175-190`).
Docs in the same step: `.claude/rules/domain-modules.md` authz paragraph and the `modules/authz/src/lib.rs:2-4`
header (role declaration is now on the wire; role editing stays `Service`-only).
(b) Step 2 declares through it; Steps 5-6 list roles through it.
(c) Additive, no schema change. Tests: `declare_roles` leaves an edited role untouched and adds a missing one;
another owner is refused; `roles` filters by the current catalog; a round trip of both through the generated stub
in `api/authz/rpc/src/tests.rs`.
(d) `[opus core-implementer]`; review core-reviewer + proof-auditor (baseline and conformance).

### Step 1b: authz `grants_of` [opus core-implementer]

(a) `AuthzQuery::grants_of(principal: Principal, kind: String, cursor: Option<String>, limit: u32) ->
Result<GrantsPage, Error>`: the principal's resource grants on `kind` in resource order, paged like `holders`, on
`grants_principal_idx` (`modules/authz/src/lib.rs:182-184`); dropped resources are left out (their grants are
deleted by `drop_resource`); a deleted principal answers an empty page. Same implementor, baseline, conformance and
rpc round-trip work as 1a.
(b) Step 6 lists a player's repositories through it.
(c) Tests: paging across two pages; a deleted player gets an empty page; a malformed cursor is Invalid.
(d) `[opus core-implementer]`; review core-reviewer + proof-auditor.

### Step 2: lore declares the preset roles [sonnet core-implementer]

(a) `modules/lore/src/catalog.rs` (role table per Q1, plus `repo-creator` per Q5),
`modules/lore/src/lib.rs:319-327` (`declare_until_done` calls `declare_roles` after `declare_kind`; `lore-catalog`
stays red until both land). `docs/reference/lore.md` lists the roles.
(b) Steps 5-6 offer these roles.
(c) Test with `FakeCatalog` (`modules/lore/src/tests.rs:81`): roles are declared after the kind; a failed
declaration retries.
(d) `[sonnet core-implementer]`.

### Step 3: `FieldKind::Ref` as a search combobox [opus core-implementer + sonnet mockup-implementer]

(a) `core/admin/src/routes/handlers.rs` (`/admin/_search` gains `&pick=1`, answering `{id, label}` JSON for one
kind), `core/admin/src/render/form.rs:115-138`, `primitives.html.tmpl:297` (a visible text input plus a hidden
input carrying the id), `admin.js` (a debounced, keyboard-driven combobox reusing the palette fetch at
`:292-314`), `portal.css`.
(b) Steps 5-6 need it. The `Ref` users today are wallet (`modules/wallet/src/admin.rs:490`, test
`admin_tests.rs:414`) and the admin goldens (`core/admin/src/golden_tests/build.rs:374,407`, `cases.rs:946,978`);
they get the picker too. The authz grant form uses `String` fields and is left as is.
(c) The hidden id is submitted, never the visible text. Without JS the field stays a text box. Tests: a handler
test of `pick=1`; the goldens re-blessed and reviewed; the wallet test passes.
(d) Backend part `[opus core-implementer]`, view part `[sonnet mockup-implementer]` (mockup-implementation skill).

### Step 4: names for service clients [sonnet core-implementer]

(a) `modules/accounts/src/admin.rs`: an `EntityLabel` for kind `oidc_client` (declared at `:836-840`), the
client's display name, like the player label at `:873`.
(b) Steps 5-6 show client holders by name.
(c) Test: a client id resolves to its name; an unknown id keeps the id.
(d) `[sonnet core-implementer]`.

### Step 5: repository Access tab: Add User, Change role, Remove [opus core-implementer]

(a) `modules/lore/src/admin.rs`: `LoreAdmin` gains `Arc<dyn AuthzWrite>` (built at `lib.rs:304` from the handle at
`lib.rs:248`, which `cmd/lore-svc/src/main.rs:34` already dials); the Access tab (`:1272-1333`); `invoke` (`:2319`)
and `prepare` (`:2330`).
(b) The first owner flow.
(c) The global rail goes: the `holders_of_kind` scan (`:569-578`), the "Global role" column (`:2139`, `:2173`),
`ACCESS_META` (`:140`, `:2186`), the "Edit overrides" link (`:1360-1380`) and `overrides_link` (`:1431`, `:2161`).
Rows: holder as `EntityRef` (player or `oidc_client`), role by display name (Q1). `PanelTool` **Add User…**
(`prepare: true`, `Then::Form`: `Ref("player")` + role `Enum` from `AuthzQuery::roles("lore")`, `repo-creator` left
out); row actions **Change role…** (prepared form) and **Remove** (Confirm naming user and repository). These
actions are dispatched in both `invoke` and `prepare` **before** `self.lore()?`; authz errors pass through. Role
Operator, as authz's own grant form. Tests in `modules/lore/src/tests/admin.rs`: the assertions on the global
column and the overrides link (`:28-29`, `:1460`, `:1472`, `:1521-1535`) rewritten; add/change/remove call
`AuthzWrite` with the repo's resource id; prepare and invoke work with no loreserver configured; an unknown role is
refused.
(d) `[opus core-implementer]`.

### Step 5b: checked grant and revoke on `AuthzWrite` [opus core-implementer]

Owner decision 2026-12-09 (Step 5 review, options 2A and 3A): Change role and Remove act only while the holder still
has the role the operator saw, and Add User refuses a principal who already holds a role on the repository.

(a) `api/authz/api/src/lib.rs:370` `AuthzWrite` gains two `#[retry_safe]` ops, carried through `authzrpc`,
`modules/authz/src/wire.rs` and `service.rs`:
- `grant_checked(kind, resource, principal, expected: Option<String>, role)`: with `expected` None it writes only when
  the principal holds no role on the resource; with `Some(r)` only while the role is `r`. Otherwise Conflict with a
  named code (one for "already holds a role", one for "the role changed"). Same principal, kind and role checks as
  `grant`. The check and the write are one statement or one transaction (`store.rs:573` `upsert_grant_tx` today
  replaces unconditionally).
- `revoke_checked(kind, resource, principal, shown: String)`: wraps the existing `Service::revoke_shown`
  (`service.rs:734`); a grant no longer `shown` (or absent) is Conflict "the role changed".
(b) A lost update across two operators; an Add User that silently replaces a creator's role.
(c) authz tests for each branch (absent/held/changed); public-api baseline, conformance policy rows and goldens as in
Step 1b; every `AuthzWrite` fake gets the two methods. `verifyctl --fast`.
(d) `[opus core-implementer]`.

### Step 5c: the Access tab uses the checked ops [opus core-implementer]

(a) `modules/lore/src/admin.rs` `write_access`: Add User calls `grant_checked(.., None, role)` and maps the
"already holds a role" Conflict to a field error on the player field pointing to Change role…; Change role calls
`grant_checked(.., Some(shown), role)` and Remove `revoke_checked(.., shown)`, `shown` taken from the row item;
"the role changed" answers a message asking to reload.
(b) Steps 2A/3A above.
(c) Tests in `modules/lore/src/tests/admin.rs`: Add on a holder is refused and writes nothing; Change/Remove after a
concurrent change are refused and write nothing; the happy paths still pass. Docs: the lore paragraph of
`.claude/rules/domain-modules.md` and `docs/reference/lore.md`.
(d) `[opus core-implementer]`.

Step 6 writes through the same checked ops. Its "Can create repositories" switch moved to Steps 6b-6c (owner 2026-12-09).

### Step 6: player Repositories tab: Add Repository, Remove, Can create repositories [opus core-implementer]

(a) `modules/lore/src/admin.rs`: a tab on kind `player` (`Point::EntityTab`, pattern
`modules/characters/src/admin.rs:23,238`) listing `grants_of(User(player), "lore")` joined to
`lore.repositories` names (a grant on the `urc-*` wildcard or on an id with no row shows "unknown repository" and
the short id); `PanelTool` **Add Repository…** (`Ref("repository")`, whose search reads only lore's DB, `:719-727`,
+ role Enum); row **Change role…** and **Remove**; the Q5 switch (grant/revoke of global `repo-creator` through
`AuthzWrite`). All dispatched before `self.lore()?`.
(b) The second owner flow.
(c) Tests: the tab lists names; add/remove hit the right resource; paging past one page; the switch sets and
clears the global role.
(d) `[opus core-implementer]`.

### Step 5d: checked ops are not retry-safe [opus core-implementer]

Owner decision 2026-12-09 (option 1c of the Step 5c review): authz cannot tell a replay from a real duplicate, so
`grant_checked` and `revoke_checked` drop `#[retry_safe]` and answer strictly again.
(a) `api/authz/api/src/lib.rs` (the two ops and their docs), `modules/authz/src/service.rs` `grant_role` /
`revoke_checked_role` (undo the same-role-is-Ok answers of dbc1545c), `modules/authz/src/checked_grant_tests.rs`,
the lore `RoleAuthz` fake (`modules/lore/src/tests/admin.rs`), any golden or conformance row that lists the ops as
retry-safe.
(b) Add User and Add Repository refuse every holder, the same role included; Change role answers "reload" when the
role is no longer the one shown, even if it is now the requested one; Remove of an absent grant answers "reload".
A lost answer reaches the operator as Unavailable.
(c) Tests: authz (None on a holder of the same role is `ALREADY_GRANTED`; Some(r) on a holder now at the target
role is `GRANT_CHANGED`; revoke on an absent grant is `GRANT_CHANGED`); lore: Add User with the same role is
refused and writes nothing. Docs: authz and lore paragraphs of `.claude/rules/domain-modules.md`,
`docs/reference/lore.md`.
(d) `[opus core-implementer]`; review core-reviewer (+ proof-auditor if a verify gate row changes).

### Step 6b: global role on the wire [opus core-implementer]

Owner decision 2026-12-09 (option 2A): Step 6's "Can create repositories" switch needs a global-role write and read
that `AuthzWrite`/`AuthzQuery` lack (global roles were only `Service` methods, `modules/authz/src/service.rs:682-800`).
(a) `api/authz/api/src/lib.rs`: `AuthzWrite` gains a checked global grant (writes only when the principal holds
no global role on the kind, else `ALREADY_GRANTED`) and a checked global revoke (only while the global role is the
shown one, else `GRANT_CHANGED`), not retry-safe, with `grant`'s principal checks; `AuthzQuery` gains the
principal's global role on a kind (`Option<String>`). authzrpc, wire, service on the existing
`write_global_role`/`delete_global_role` paths, conformance policy rows, goldens, lore fakes.
(b) Step 6c uses them.
(c) Tests: each answer of the three ops, over the wire too. Docs: authz paragraph of `domain-modules.md`.
(d) `[opus core-implementer]`; review core-reviewer + proof-auditor (conformance rows).

### Step 6c: the "Can create repositories" switch [opus core-implementer]

(a) `modules/lore/src/admin.rs`: on the player Repositories tab, a switch reading the player's global role on
`lore`: on when it is `repo-creator`; turning it on grants `repo-creator` globally (checked, None), off revokes it
(checked, shown `repo-creator`). Another global role (set on the authz page) is shown read-only and the switch does not
replace it. Dispatched before `self.lore()?`.
(b) Q5.
(c) Tests: on/off write the global role; another global role is shown and not replaced; a stale switch answers
"reload". Docs: lore paragraph of `domain-modules.md`, `docs/reference/lore.md`.
(d) `[opus core-implementer]`.

### Step 7: mockup update [sonnet mockup-implementer]

(a) `UILayout/redesign/assets/pages-lore.js:127-133` (Access tab with Add User), `:148-153` and `:166-169` (global
role select and overrides matrix removed), `registry.js:73,81,113,131-132` (player Repositories tab with the Q5
switch).
(b) Keeps the mockup the spec (the owner's decision overrides its global-role model).
(c) Data shape matches Steps 5-6.
(d) `[sonnet mockup-implementer]`.

### Step 8: live check on Hetzner [owner]

Deploy the swarog binary, then the owner runs both flows on `swarog.arcx.dev/admin` and checks that the Lore CLI
sees the new access. A failure is reported, not fixed in a loop.

## Verification

Per step: the crate's tests (`cargo test -p authz`, `-p authzrpc`, `-p lore`, `-p accounts`, `-p admin`, `-p
wallet`); Steps 1a and 1b add `verifyctl --fast`. At the end, the workspace suite once, one rollout at a time.

## Risks

- A trait addition breaks every fake; Step 1 lists them, and the compiler is the check.
- The combobox changes the wallet form and the admin goldens; Step 3 re-blesses and reviews them.
- A global role set on the authz expert page still grants access but is not shown in the Lore views (Q5).
