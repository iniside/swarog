# Odoo 19 Community spike

Date: 2026-12-20

Status: done; plan `real-world-shop` step 0 (SWG-368). Run locally with `scripts/odoo-demo/compose.yml` (official images
`odoo:19` 19.0-20261215 and `postgres:17`), database `shop`, modules `sale_management`, `stock`, `base_automation`.

## Results

| Check | Result |
|---|---|
| Demo data through the Docker image | **Works.** `docker compose run --rm odoo odoo -d shop -i sale_management,stock --with-demo --stop-after-init` (about 70 s). Demo products are office furniture (desks, cabinets, storage box, bin) with prices and stock. |
| JSON-2 on self-hosted Community | **Works, no plan restriction.** `POST /json/2/<model>/<method>`, headers `Authorization: bearer <key>`, `X-Odoo-Database: shop`, JSON body of named arguments; answers 200 with the bare result. The "Custom plan" note in the docs applies to Odoo Online only. |
| API key | Created with `res.users.apikeys._generate('rpc', name, expiration)` from `odoo shell` (a scripted setup); in the UI it is Preferences, Account Security. |
| Products and stock | `product.product` `search_read` with `is_storable = true`: `default_code` (a stable external ref), `list_price`, `qty_available`, `free_qty`, `virtual_available`. |
| Sales order | `sale.order` `create` with `partner_id`, `client_order_ref` (our order id) and `order_line` `[0,0,{product_id, product_uom_qty}]`; `search_read` on `client_order_ref` finds it (the search before create); `action_confirm` answers `true` and creates an outgoing `stock.picking` (`origin` = the order name, `state` `assigned`). |
| Stock after confirm | `free_qty` drops by the reserved quantity at once (18 → 15); `qty_available` drops only when the picking is done. |
| Picking done | `stock.picking` `button_validate` on a fully reserved picking answers `true` and sets `state = done`, `date_done`. |
| Cancel | `sale.order` `action_cancel` on a confirmed order answers `true`, `state = cancel`, the reservation returns to `free_qty`. |
| Currency | The demo company is in **USD**, PLN inactive. Activating PLN and writing it as the company currency works on this database (no accounting module installed); a PLN pricelist can be created too. BLIK (PLN only) is reachable after that. |
| Outbound webhook | **Works from Community.** An `ir.actions.server` with `state = webhook` (`webhook_url`, `webhook_field_ids`) run by a `base.automation` (trigger `on_state_set` on `stock.picking.state`) posts JSON `{"_action", "_id", "_model", "id", "state"}` with `python-requests` on every state change. **No signature or secret header**, and the same state can be posted twice. |

## What this changes in the plan

- **Stock level for the feed (D3, step 8b):** `free_qty` counts only reserved demand. A confirmed order for a product
  with no free stock is not reserved: `free_qty` stays 0 while `virtual_available` goes negative (-11 in the demo). The
  feed should send `max(0, min(free_qty, virtual_available))` so confirmed but unreserved sales are subtracted, and
  `erp` should treat an order as "confirmed" (reflected) after `action_confirm` returns, not after reservation.
- **Revision:** product `write_date` does not change on stock moves (the quant's does), so the plan's choice of erp's own
  monotonic `source_rev` stands; no Odoo field is needed.
- **Webhooks are wake-up hints only:** unsigned and duplicated, so `erp` never trusts their body; a webhook only
  triggers an early sync that re-reads through JSON-2. A secret goes in the URL path. Polling stays the source.
- **Currency:** the demo setup script activates PLN and sets it as the company currency before the first product read.
- **External ref:** `default_code` is present on the demo products; products without one fall back to the Odoo id.

## Not checked

- Partial reservation and backorders on validate (a picking with less stock than ordered returns a wizard action).
- Rate limits or timeouts of the JSON-2 endpoint under load.
- Archiving a product (`active = false`) as the signal for `retire`.
