use crate::order_mail_text_tests::paid_order;
use crate::short_mail_text::short_mail;

#[test]
fn it_says_both_choices_in_words_and_links_to_the_page() {
    let shop = "https://shop.example/kovan/".parse().unwrap();
    let order = paid_order("o-1", "u-1");
    let pl = short_mail(&shop, Some("pl"), &order);
    assert_eq!(pl.subject, "Zamówienie KV-1024: możliwe opóźnienie");
    assert!(
        pl.body.starts_with(
            "Zamówienie KV-1024 ze sklepu shop.example może się opóźnić, bo brakuje produktu.\n\n\
             Możesz:\n- poczekać, aż będziemy mogli wysłać zamówienie, albo\n\
             - zrezygnować z całego zamówienia i dostać z powrotem całą zapłaconą kwotę.\n\n\
             Jeśli strona zamówienia pokazuje ten wybór, wybierz tam. "
        ),
        "{}",
        pl.body
    );
    for language in [Some("en"), None] {
        let en = short_mail(&shop, language, &order);
        assert_eq!(en.subject, "Order KV-1024: possible delay");
        assert!(
            en.body.starts_with(
                "Order KV-1024 from shop.example may be delayed because a product is short.\n\n\
                 You can:\n- wait until we can send the order, or\n\
                 - give up the whole order and get back all the money you paid.\n\n\
                 If the page of the order shows this choice, make it there. "
            ),
            "{}",
            en.body
        );
        assert!(en.body.contains("\nhttps://shop.example/kovan/#/orders/o-1\n"));
    }
    assert!(pl.body.contains("\nhttps://shop.example/kovan/#/orders/o-1\n"));
    assert!(!pl.body.contains("Kask"), "which product is short is not known");
}
