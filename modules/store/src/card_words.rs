//! The code, titles and labels of a card's variants, and how much of them one answer can carry.

use storeapi::{CardVariant, FamilyCard, LocalText};

/// What the frame of the internal edge leaves for them beside the rest of the largest page.
const MOST_BYTES: usize = edge::MAX_FRAME / 8;

/// The JSON around the values of one variant, and around the labels of one axis.
const FIELD_NAMES: usize = r#""code":"","title":"","titles":{"pl":"","en":""},"#.len();
const LABEL_NAMES: usize = r#","axis_label":{"pl":"","en":""},"value_label":{"pl":"","en":""}"#.len();

fn json_bytes(text: Option<&str>) -> usize {
    let byte = |b: u8| match b {
        b'"' | b'\\' => 2,
        0..=0x1f => 6,
        _ => 1,
    };
    text.map_or(0, |text| text.bytes().map(byte).sum())
}

fn of_text(text: &LocalText) -> usize {
    json_bytes(text.pl.as_deref()) + json_bytes(text.en.as_deref())
}

/// At least what the words of the variant take in JSON.
fn bytes_of(v: &CardVariant) -> usize {
    let labels = v
        .axes
        .iter()
        .map(|a| LABEL_NAMES + of_text(&a.axis_label) + of_text(&a.value_label));
    let own = json_bytes(v.code.as_deref()) + json_bytes(v.title.as_deref()) + of_text(&v.titles);
    FIELD_NAMES + own + labels.sum::<usize>()
}

/// Leaves the words out of the first card that no longer fits and of every one after it, so a card has
/// them for all its variants or for none.
pub(crate) fn keep_what_fits<'a>(cards: impl Iterator<Item = &'a mut FamilyCard>) {
    let mut taken = 0;
    for card in cards {
        if taken <= MOST_BYTES {
            taken += card.variants.iter().map(bytes_of).sum::<usize>();
        }
        if taken > MOST_BYTES {
            card.variants.iter_mut().for_each(strip);
        }
    }
}

fn strip(v: &mut CardVariant) {
    v.code = None;
    v.title = None;
    v.titles = LocalText::default();
    for axis in &mut v.axes {
        axis.axis_label = LocalText::default();
        axis.value_label = LocalText::default();
    }
}

#[cfg(test)]
#[path = "card_words_tests.rs"]
mod tests;
