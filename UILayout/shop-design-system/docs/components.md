# Component catalogue

Every component lives in `src/components/<File>.tsx` and is imported as
`@kovan/ds/components/<File>`. All visible text comes in through props (`label`,
`*Label`, `title`, ...), so the app passes English or Polish. The live specimens
are on the shop's `/library` page.

**Proposed** marks a component that serves a capability the Swarog backend does
not have yet. The backend shop work (the real-world shop plan) covers catalog,
stock, orders, payments and refunds, shipping and ERP sync. B2B companies and
invoices, loyalty, gift cards, reviews and Q&A, bundles, product configuration,
limited drops, agent search and agent spending limits are not part of it. A
proposed component is a design for that future capability; in the demo it runs
on mock data.

Shared types used below: `Tone` is `'neutral' | 'accent' | 'success' |
'warning' | 'danger' | 'info'` (from `Feedback`). `IconName` is a key of the
icon set in `src/icons.ts`. `LinkRender` (from `Navigation`) is
`(to, children, className, options?) => ReactNode`, so the app supplies its
router link.

## Icons (`src/icons.ts`)

- `Icon` — a named icon. Props: `name: IconName`, `size` (`xs`, `sm`, `md`,
  `lg`, `xl`; default `md`), `label` (gives it an accessible name; without it
  the icon is decorative), plus lucide props. `icons` is the name map;
  `IconComponent` is the lucide icon type for direct lucide imports.

## Button

- `Button` — the action button. Props: `variant` (`primary`, `secondary`,
  `ghost`, `danger`), `size` (`sm` 36 px, `md` 44 px, `lg` 48 px), `loading`,
  `block`, `iconStart`, `iconEnd`, `forceState` (`hover`, `focus`, `active`;
  for the library only), plus native button props. States: rest, hover (primary
  glows), active (pressed), focus, disabled, loading.
- `buttonClass({ variant, size, block, className })` — the same classes as a
  string, for links that look like buttons.

## Field

- `Input`, `Textarea` — labelled text fields. Props: `label`, `hint`,
  `error`, `hideLabel` (visually hidden label), native props (`rows` default 4
  on `Textarea`). States: rest, focus, error (message tied to the field),
  disabled.
- `Select` — labelled native select. Props: as above plus `options:
  SelectOption[]` or `children` (for optgroups).
- `SearchField` — search input with an icon. Props: `label`, `intent` (agent
  search styling), `icon`, `trailing` (slot at the end), native props.

## Choice

- `Checkbox`, `Radio`, `Switch` — labelled native choices. Props: `label`,
  `hint`, native input props. States: unchecked, checked, focus, disabled.
- `Segmented<T>` — a single-choice segmented control. Props: `label`, `value`,
  `options: SegmentedOption<T>[]`, `onChange`, `size`.
- `QuantityControl` — minus / count / plus. The count is announced politely;
  a limit shows a warning status line. Props: see `QuantityControlProps`.

## Inputs

- `TextLink` — styled anchor. Props: `variant` (`inline`, `standalone`,
  `external`), `externalLabel` (screen-reader note for external links), native
  anchor props. `textLinkClass({ variant, className })` returns the classes.
- `ButtonLink` — an anchor that looks like a button.
- `Stepper` — numeric field with steppers and an error line (`role="alert"`).
  Props: see `StepperProps`.
- `Slider` — range input with a live value read-out. Props: `label`, `value`,
  `min`, `max`, `step`, `onChange`, `format`, `disabled`, `hint`.

## Feedback

- `Chip` — toggle or removable chip. Props: `selected`, `onRemove`,
  `removeLabel`, native button props.
- `Badge` — small label in a tone. Props: `tone` (default `accent`), `children`.
- `Tag` — neutral label.
- `StatusPill` — status with a dot and a text label. Props: `tone`, `label`,
  `live` (pulsing dot for a live state).
- `Banner` — notice block with a tone icon by default. Props: `tone` (default
  `info`), `title`, `children`, `action`, `icon`.
- `Skeleton` — loading placeholder shaped by its `className`. Props: `label`.
- `Progress` — labelled bar. Props: `value`, `max`, `label`, `tone`.
- `Countdown` — time left to `endsAt`. Props: `endsAt`, `now`, `label`,
  `expiredLabel`, `warnUnderMs` (default 5 min), `onExpire`. States: running,
  warning, expired. `formatRemaining(ms)` formats the time.
- `Avatar` — initials from `name`.
- `Rating` — stars with a text value. Props: `value`, `count`, `label`.
- `toneText`, `toneBorder`, `toneDot` — tone-to-class maps.

## Overlay

- `Modal` — centred dialog. `Drawer` — side panel (`side`, default `right`).
  Both take `DialogProps`: `open`, `onClose`, `title`, `closeLabel`,
  `children`, `footer`. Both animate, trap focus, return it on close and lock
  page scroll.
- `useScrollLock(active)` — locks page scroll while `active`.
- `Tooltip` — short text on hover and focus. Props: `text`, `children`,
  `placement` (`top`, `bottom`).
- `Popover` — anchored panel. Props: `open`, `onClose`, `children`, `align`
  (default `start`), `label`, `ignore` (elements whose clicks do not close it).
- `ToastProvider` (`dismissLabel`) and `useToast()` — toasts. A toast is
  `ToastInput`: `title`, `body`, `tone`, `actionLabel` and `onAction` (for undo),
  `ttlMs`.

## Structure

- `Tabs` — tab list and panels. Props: `items: TabItem[]`, `label`, `initial`.
- `Accordion` — disclosure list. Props: `items: { id, title, content }[]`.
- `Breadcrumbs` — Props: `items: Crumb[]`, `label`.
- `Pagination` — Props: `page`, `pages`, `onChange`, `label`,
  `previousLabel`, `nextLabel`.
- `DataTable<Row>` — Props: `columns: Column<Row>[]`, `rows`, `rowKey`,
  `caption`.
- `Timeline` — ordered steps. Props: `steps: TimelineStep[]`, `label`.

## Navigation

- `Header` — site header frame. Props: `label`, `children`, `secondary`,
  `below`.
- `MegaMenu` — category menu. Props: `open`, `onOpenChange`, `trigger`,
  `label`, `categories: MegaCategory[]`, `featured: MegaFeature[]`,
  `linksTitle`, `links: MegaLink[]`, `allLink`, `link: LinkRender`.
- `NavList` — a group of links. Props: `group: NavGroup`, `link`,
  `onNavigate`.
- `Footer` — Props: `brand`, `note`, `columns`, `link`, `bottom`.
- `MobileNav` — bottom bar on small screens. Props: `label`,
  `items: MobileNavItem[]`, `link`.
- `CountDot` — count badge on an icon (cart). Props: `count`, `label`.
- `navLinkClass(current)`, `navIconClass(current)` — class helpers.

## Product

- `ImageSlot` — the product image placeholder: a silhouette, never a photo.
  Props: `shape` (`knife`, `pan`, `axe`, `tool`, `hook`, `candle`, `bottle`, `neutral`),
  `ratio` (`square`, `portrait`, `wide`), `alt`, `lit` (glow), `caption`.
- `Price` — Props: `amount`, `secondary` (for example net beside gross),
  `reduction` (`lowest`: the lowest price of the 30 days before the reduction,
  struck through after `label`; `current` names `amount` to a screen reader),
  `hidden`, `size`.
- `StockIndicator` — Props: `tone`, `label`, `detail`.
- `ProductCard` — grid card. Props: `name`, `subtitle`, `shape`, `price`,
  `stock`, `badge`, `reason`, `link`, `actions`.
- `VariantPicker` — Props: `label`, `options: VariantOption[]`, `value`,
  `onChange`, `unavailableLabel`. States: selected, unavailable.
- `ProductGallery` — Props: `shape`, `name`, `views`, `active`, `onSelect`,
  `main` (slot for the 3D viewer).

## ProductDetail

- `TabStrip` — in-page section tabs (`TabStripItem[]`).
- `SourceFrame` — wraps content an agent may cite. Props: `id`, `mark:
  SourceMarkProps`, `children`.
- `SpecTable` — product specifications.
- `RatingBreakdown` — stars histogram. **Proposed.**
- `ReviewCard` — Props: `id`, `author`, `rating`, `ratingLabel`, `date`,
  `verified`, `themes`, `text`, `photos`, `helpful`, `reply`, `mark`.
  **Proposed.**
- `QaItem` — a question and its answers. **Proposed.**

## Bundle

- `BundleCard` — a set sold together. Props: `title`, `blurb`,
  `pieces: BundlePiece[]`, `listPrice`, `listLabel`, `price`, `priceLabel`,
  `saving`, `action`, `footnote`, `headingLevel`. **Proposed.**

## Configure

- `OptionSwatch` — material or finish swatch (`SwatchOption`, tints `oak`,
  `walnut`, `ash`, `satin`, `forge`, `none`). **Proposed.**
- `PriceLines` — price that updates as options change (`PriceLine[]`, read out
  politely). **Proposed.**
- `CompareTable` — side-by-side compare (`CompareColumn[]`, `CompareRow[]`).

## Browse

- `Hero` — page hero. Props: `eyebrow`, `title`, `lead`, `actions`, `media`,
  `footnote`.
- `SectionHead` — section title with a reason line. Props: `id`, `title`,
  `reason`, `action`.
- `DropBanner` — limited batch banner. Props: `eyebrow`, `title`, `lead`,
  `shape`, `alt`, `status`, `left`, `batch`, `leftLabel`, `meterLabel`,
  `actions`, `note`, `dimmed`. **Proposed.**
- `ProductRow` — list-view product. Props as `ProductCard` plus `nameNode`,
  `meta`.
- `FilterGroup` — fieldset for filters. Props: `legend`, `children`.
- `FreeShippingMeter` — progress to free shipping. Props: `value`, `goal`,
  `label`, `message` (read out politely), `done`, `action`.
- `ProofTicker` — rotating social-proof line. Props: `items`, `label`,
  `pauseLabel`, `playLabel`, `intervalMs` (default 7000). States: playing,
  paused (silent when paused). **Proposed.**
- `GiftSlip` — gift note preview. Props: `title`, `lines: SlipLine[]`,
  `message`, `messageEmpty`, `dateLabel`, `date`, `footer`, `wrapLabel`.
  **Proposed.**
- `Highlight` — marks `terms` in `text`.
- `MakingStrip` — how-it-is-made steps. Props: `steps: { title, body, link }[]`.

## Commerce

- `CartLine` — Props: `name`, `detail`, `shape`, `price`, `quantity`, `note`,
  `actions`.
- `OrderSummary` — totals block. Props: `title`, `rows: SummaryRow[]`,
  `totalLabel`, `total`, `totalNote`, `after: SummaryRow[]` (how the total is
  paid, below it), `footer`, `gift`, `giftNote`.
- `PaymentMethodPicker` — radio group of methods. Props: `label`,
  `options: PaymentOption[]`, `value`, `onChange`.
- `MapFrame` — schematic map with pins (lockers, stores). Props: `label`,
  `pins: MapPin[]`, `selected`, `onSelect`, `route`.

## Checkout

- `CheckoutSteps` — step indicator. Props: `label`, `steps: CheckoutStep[]`
  with `StepState` `done`, `current`, `coming`.
- `ReservationBar` — stock reservation timer. Props: `endsAt`, `startedAt`,
  `now`, `label`, `text`, `expiredLabel`, `warnUnderMs` (default 5 min),
  `onExpire`, `warnSlot`. States: running, warning, last minute, expired.
- `AddressForm` — address fields (`name`, `line1`, `line2`, `postcode`, `city`,
  `phone`, and with `business` also `company`, `vat_id`). Props: `idPrefix`,
  `value`, `errors`, `onChange`, `onBlur`, `labels`, `business`, `legend`.
- `ConfirmSeal` — payment outcome. Props: `state` (`waiting`, `confirmed`,
  `failed`), `label`.
- `ProviderFrame` — frame around a payment provider's step, so the provider's
  page reads as a different party. Props: `brand`, `notice`, `children`,
  `footer`.

## Orders

- `OrderCard` — an order in a list.
- `IssuePanel` — a problem on an order with its resolution actions.
- `IssueFact` — one fact in an issue. Props: `label`, `value`, `tone`.
- `TrackingPanel` — shipment tracking.

## Account

- `AccountNav` — account section navigation (`AccountNavItem[]`).
- `Panel` — titled panel.
- `StatTile` — one figure.
- `SettingsRow` — Props: `title`, `description`, `children` (the control).
- `RuleList` — checklist of rules met or missing (password rules). Props:
  `label`, `rules: { label, met }[]`, `metLabel`, `missingLabel`.
- `PointsMeter` — loyalty points. **Proposed.**
- `TierLadder` — loyalty tiers (`TierStep[]`, `TierState` `reached`, `current`,
  `next`, `locked`). **Proposed.**
- `GiftCardFace` — Props: `amount`, `code`, `status`, `caption`, `dimmed`.
  **Proposed.**

## Business

All B2B parts are **proposed**: company accounts, roles, credit, approvals and
invoices.

- `Panel` — titled panel with an optional `tone`.
- `FactList` — label/value list (`Fact[]`, `columns` 1 or 2).
- `CompanyCard` — Props: `name`, `legal`, `facts`, `badge`.
- `RoleBadge` — `role` (`manager`, `buyer`, `accountant`), `label`.
- `CreditMeter` — trade credit used. Props: `used`, `limit`, `label`,
  `usedLabel`, `availableLabel`, `note`.
- `InvoiceStatus` — `status` (`paid`, `due`, `overdue`), `label`.
- `StatTile` — figure with `detail` and `tone`.
- `ApprovalCard` — an order waiting for approval. Props: `title`, `meta`,
  `amount`, `reason`, `status`, `note`, `children`, `actions`.
- `SkuPasteBox` — paste SKU lines, with a mark per line
  (`PasteLineMark | null`). Props: `label`, `hint`, `value`, `onChange`,
  `marks`, `placeholder`.
- `LineIssue` — a problem with one pasted line. Props: `tone`, `title`,
  `children`, `actions`.
- `InvoiceSheet`, `PartyBlock` — a printable invoice and its seller/buyer
  blocks.

Content parts in the same file (used by the about, guide and status pages, not
proposed):

- `Article`, `ProseSection` — long-form text.
- `StepList` — numbered steps with optional media.
- `DoDont` — do / don't lists.
- `StatGrid` — key figures.
- `PersonCard` — Props: `name`, `role`, `bio`.
- `Highlight` — marks `query` in `text`.
- `SystemStatusRow` — Props: `name`, `role`, `state`, `tone`.
- `SubNav`, `subNavLink(active)` — in-section navigation.

## AgentUI

- `Thinking` — "working" indicator (`role="status"`). Props: `label`.
- `AgentBlock` — frame for agent output, marked as such. Props: `title`,
  `badge`, `children`.

## AgentChat

**Proposed** (shopping assistant).

- `ChatConversation` — the message log (`role="log"`, new messages read out).
  Props: `label`, `children`.
- `ChatNote` — system note in the log.
- `StreamedText` — text that appears as it streams. Props: `shown`, `full`,
  `done`.
- `PromptChips` — suggested prompts. Props: `label`, `prompts`, `onPick`,
  `disabled`.
- `ChatComposer` — input and send. Props: `value`, `onChange`, `onSubmit`,
  `label`, `placeholder`, `sendLabel`, `disabled`.
- `ChatCard` — a card the agent proposes. Props: `title`, `icon`, `badge`,
  `children`, `actions`.
- `ActionLog`, `ActionLogItem` — what the agent did, each with undo. Item
  props: `label`, `time`, `undone`, `undoLabel`, `undoneLabel`, `onUndo`.

## AgentSearch

**Proposed** (retrieval search with reasons).

- `RetrievalTrace` — the steps a search took (`TraceStep[]`).
- `ScoreBar` — a score as a bar with text. Props: `label`, `value`, `max`,
  `display`, `strong`.
- `PassageRow` — a retrieved passage with marked terms and score.
- `ReasonCard` — a result with its rank, reason and sources.
- `markTerms(text, terms)` — helper.

## AgentAccount

**Proposed** (agent accounts with spending limits).

- `BudgetMeter` — spend against budget; `budgetLevel(spent, budget, nearAt)`
  gives `normal`, `near` or `over`.
- `LimitField` — editing a spending limit.
- `SecretField` — shows a key once, with copy feedback read out.
- `ApprovalCard` — an agent purchase waiting for the person.
- `ActivityRow` — one agent action. Props: `icon`, `tone`, `title`, `time`,
  `meta`, `children`.

## Platform

The "Under the hood" layer that shows the backend at work.

- `EventCard` — one platform event (`HoodEvent`: `id`, `at`, `name`, `plain`,
  `source`, `destination`, `path`, `payload`, `proposed`). Props: `event`,
  `active`, `proposedLabel`, `payloadLabel`, `onSelect`, `systemLabel`. A
  `proposed` event shows a warning badge with `proposedLabel`.
- `SystemDiagram` — the systems and the path an event takes
  (`DiagramSystem[]`).
- `HoodMarker` — outlines a part of the page that a backend system serves.
  Props: `label`, `children`, `on`.
- `DiffRow` — a before/after change (`DiffKind` `added`, `removed`, `changed`).
- `AgentMessage` — one message (`from` `agent` or `user`).
- `AgentSuggestion` — a suggestion with its reason and actions.
- `SourceCitation` — a cited passage with optional score and `onOpen`.

## DemoBar

- `DemoBar` — the bar that says this is a demo and holds demo controls. Props:
  `label`, `tag`, `primary`, `secondary`, `compact`, `note`, `strip`.
- `DemoTag` — the "DEMO" label.
- `DemoStrip` — caption line under the bar. Props: `caption`, `meta`,
  `progress`.
- `DemoControlGroup` — labelled group of controls.

## Brand

- `LogoMark`, `Wordmark`, `Logo` (`compact`, `label`) — the KOVAN logo.

## Illustration

- `Illustration` — line art for empty and error states. `scene`:
  `empty-cart`, `no-results`, `no-orders`, `error`, `offline`, `empty-list`.

## Viewer3D

- `Viewer3D` — interactive product model. Props: `shape`, `alt`, `model` (a
  glTF/GLB URL), `wood` (`oak`, `walnut`, `ash`), `finish` (`satin`, `forge`),
  `engraving`, `engravingFont` (`block`, `serif`, `mono`), `engravingPlace`
  (`body`, `handle`), `ratio`, `spin`, `labels: Viewer3DLabels` (`badge`,
  `hint`, `reset`, `unavailable`, `zoomIn`, `zoomOut`). States: procedural
  model, loaded model, model failed (falls back to procedural), no WebGL or
  scene error (falls back to `ImageSlot` with the `unavailable` caption),
  reduced motion (still, no spin). Engraving and wood choice are **proposed**
  (configuration).
