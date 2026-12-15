# WidthSwitch

The one global page-width control: a small segmented control in the topbar with three positions, Standard, Wide and Full.

## When to use

Once, in the topbar of both products. It sets `data-width` on `<html>`; `bundle.css` centers the whole frame (sidebar and content, `.app`) and caps its width from that attribute:

| `data-width` | `.app` max-width |
| --- | --- |
| `standard` (default, also when the attribute is missing) | `--frame-standard` (1440px) |
| `wide` | `--frame-wide` (1920px) |
| `full` | none |

## What the consumer provides

Markup: `div.width-switch[role=group]` with three `button[aria-pressed]` (or `.on`) children. The page wiring sets the attribute on click and persists the choice in a cookie, the same way as the theme, so the width is set before first paint.

## Do and don't

- Do keep one width for every page: diff, code and table pages use the same frame.
- Don't let a page widen itself or set its own `max-width`; `.page` has none.
