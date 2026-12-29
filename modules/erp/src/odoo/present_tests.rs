use serde_json::{json, Value};
use shippingapi::Present;

use super::double::{OdooDouble, Recorded};
use super::present::PRESENT_MARK;
use crate::adapter::{ErpAdapter, ErpError};

fn present() -> Present {
    Present {
        message: "Sto lat <b>Ola</b> & Jan\nMama".into(),
        wished_day: Some("2027-01-15".into()),
        hide_prices: true,
    }
}

fn writes(odoo: &OdooDouble, model: &str) -> Vec<Value> {
    let path = format!("/json/2/{model}/write");
    let of_model = |r: &Recorded| r.path == path;
    odoo.seen().into_iter().filter(of_model).map(|r| r.body).collect()
}

#[tokio::test]
async fn a_present_is_the_note_of_each_open_picking_once_and_plain_text_in_it() {
    let odoo = OdooDouble::start().await;
    let note = format!(
        "<p>{PRESENT_MARK}<br/>No prices in the parcel.<br/>Wished day, not a promise: 2027-01-15<br/>\
         Message for the recipient:<br/>Sto lat &lt;b&gt;Ola&lt;/b&gt; &amp; Jan<br/>Mama</p>"
    );
    odoo.answer("sale.order", |_| Some((200, json!([{"id": 42, "name": "S00042"}]))));
    odoo.reply(
        "stock.picking",
        "search_read",
        200,
        json!([
            {"id": 1, "state": "assigned", "note": false},
            {"id": 2, "state": "done", "note": false},
            {"id": 3, "state": "waiting", "note": note},
            {"id": 4, "state": "confirmed", "note": "<p>Fragile</p>"},
        ]),
    );
    odoo.reply("stock.picking", "write", 200, json!(true));
    odoo.reply("stock.picking", "write", 200, json!(true));
    odoo.odoo().note_present("42", &present()).await.unwrap();
    assert_eq!(
        odoo.seen()[1].body["domain"],
        json!([["origin", "=", "S00042"], ["state", "!=", "cancel"]])
    );
    assert_eq!(
        writes(&odoo, "stock.picking"),
        vec![
            json!({"ids": [1], "vals": {"note": note}}),
            json!({"ids": [4], "vals": {"note": format!("<p>Fragile</p>{note}")}}),
        ]
    );

    odoo.reply("stock.picking", "search_read", 200, json!([]));
    let none = odoo.odoo().note_present("42", &present()).await.unwrap_err();
    assert!(
        matches!(&none, ErpError::Rejected(m) if m.contains("S00042 has no delivery") && !m.contains("Sto lat")),
        "{none:?}"
    );
}

#[tokio::test]
async fn a_locked_order_keeps_its_text_and_the_others_lose_theirs() {
    let odoo = OdooDouble::start().await;
    odoo.answer("sale.order", |_| {
        Some((200, json!([{"id": 7, "name": "S00007"}, {"id": 8, "name": "S00008"}])))
    });
    odoo.answer("stock.picking", |_| Some((200, json!([{"id": 3}]))));
    let line = |id: i64, order: i64, name: &str| json!({"id": id, "name": name, "order_id": [order, "S"], "product_id": [31, "[ENGRAVING] Engraving"]});
    let lines = json!([
        line(70, 7, "Grawerunek: Ala"),
        line(80, 8, "Grawerunek: Ola"),
        line(81, 8, "[ENGRAVING] Engraving"),
        line(82, 8, "Grawerunek: Ewa"),
    ]);
    odoo.answer("sale.order.line", move |_| Some((200, lines.clone())));
    odoo.reply("stock.picking", "write", 200, json!(true));
    let locked = json!({"name": "odoo.exceptions.UserError", "message": "Grawerunek: Ala"});
    odoo.reply("sale.order.line", "write", 422, locked);
    odoo.reply("sale.order.line", "write", 200, json!(true));
    let (orders, refs) = (
        ["o-7".to_owned(), "o-8".to_owned()],
        ["ENGRAVING".to_owned(), "odoo-31".to_owned()],
    );
    let refused = odoo.odoo().clear_order_texts(&orders, &refs).await.unwrap_err();
    assert!(
        matches!(&refused, ErpError::Rejected(m) if m.contains("(sale.order 7)") && !m.contains("Ala")),
        "{refused:?}"
    );

    let seen = odoo.seen();
    assert_eq!(
        seen[0].body["domain"],
        json!([["client_order_ref", "in", ["o-7", "o-8"]]])
    );
    assert_eq!(
        seen[1].body["domain"],
        json!([["origin", "in", ["S00007", "S00008"]], ["note", "ilike", PRESENT_MARK]])
    );
    assert_eq!(
        writes(&odoo, "stock.picking"),
        vec![json!({"ids": [3], "vals": {"note": false}})]
    );
    let asked = seen.iter().find(|r| r.path.contains("sale.order.line/search")).unwrap();
    assert_eq!(
        asked.body["domain"],
        json!([
            ["order_id", "in", [7, 8]],
            "|",
            ["product_id.default_code", "in", ["ENGRAVING"]],
            ["product_id", "in", [31]]
        ])
    );
    assert_eq!(
        writes(&odoo, "sale.order.line"),
        vec![
            json!({"ids": [70], "vals": {"name": "[ENGRAVING] Engraving"}}),
            json!({"ids": [80, 82], "vals": {"name": "[ENGRAVING] Engraving"}}),
        ]
    );
}
