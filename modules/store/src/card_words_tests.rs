use storeapi::*;

use super::*;

fn text(value: &str) -> LocalText {
    LocalText {
        pl: Some(value.into()),
        en: Some(value.into()),
    }
}

/// `count` variants whose words are as long as a feed can make them.
fn card(count: usize) -> FamilyCard {
    let quotes = |n: usize| text(&"\"".repeat(n));
    let axis = CardAxis {
        axis: "size".into(),
        value: "s".into(),
        axis_label: quotes(MAX_AXIS_LABEL_BYTES),
        value_label: quotes(MAX_AXIS_LABEL_BYTES),
    };
    let variant = CardVariant {
        product_id: "p".into(),
        code: Some("\u{1}".repeat(MAX_EXTERNAL_REF_BYTES)),
        title: Some("\u{1}".repeat(MAX_TITLE_BYTES)),
        titles: quotes(MAX_LOCAL_TITLE_BYTES),
        axes: vec![axis; MAX_PRODUCT_AXES],
        price: 1,
        currency: "PLN".into(),
        available: 0,
        vat_rate_bp: None,
        reduction: None,
        filtered_out: false,
    };
    FamilyCard {
        id: "f".into(),
        source: "s".into(),
        name: "n".into(),
        names: LocalText::default(),
        tagline: LocalText::default(),
        badge: LocalText::default(),
        tags: Vec::new(),
        category: None,
        image: None,
        rating: None,
        variants: vec![variant; count],
    }
}

fn stripped(card: &FamilyCard) -> FamilyCard {
    let mut card = card.clone();
    card.variants.iter_mut().for_each(strip);
    card
}

fn bytes(cards: &[FamilyCard]) -> usize {
    serde_json::to_vec(cards).unwrap().len()
}

/// The rest of the frame is that of `the_largest_page_of_feed_values_fits_the_edge_frame`.
#[test]
fn the_words_of_the_largest_page_keep_to_their_part_of_the_frame() {
    let full = vec![card(MAX_FAMILY_VARIANTS); MAX_PAGE_LIMIT as usize];
    let bare: Vec<FamilyCard> = full.iter().map(stripped).collect();
    assert!(bytes(&full) > edge::MAX_FRAME, "without a limit the page is refused");

    let mut page = full.clone();
    keep_what_fits(page.iter_mut());
    let words = bytes(&page) - bytes(&bare);
    assert!(words <= edge::MAX_FRAME / 8, "{words} bytes");
    let kept = page.iter().take_while(|c| c.variants[0].code.is_some()).count();
    assert!(kept > 0);
    assert_eq!((&page[..kept], &page[kept..]), (&full[..kept], &bare[kept..]));
}

#[test]
fn an_answer_that_fits_keeps_every_word() {
    let full = vec![card(1); MAX_PAGE_LIMIT as usize];
    let mut page = full.clone();
    keep_what_fits(page.iter_mut());
    assert_eq!(page, full);
}
