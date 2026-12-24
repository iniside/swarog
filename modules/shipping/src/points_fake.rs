//! Invented parcel lockers for trying the shop out; every name says "test".

use async_trait::async_trait;
use shippingapi::Locker;

use crate::points::PointsProvider;

/// Town, the start of its codes, the start of its postal codes and how many lockers it has.
const TOWNS: [(&str, &str, &str, usize); 5] = [
    ("Warszawa", "WAW", "00-9", 24),
    ("Kraków", "KRA", "30-9", 6),
    ("Łódź", "LOD", "90-9", 4),
    ("Gdańsk", "GDA", "80-9", 3),
    ("Nowy Sącz", "NSA", "33-3", 2),
];

pub(crate) struct FakePoints(Vec<Locker>);

impl FakePoints {
    pub(crate) fn new() -> FakePoints {
        let of_town = |(city, code, postal, count): (&str, &str, &str, usize)| {
            let (city, code, postal) = (city.to_owned(), code.to_owned(), postal.to_owned());
            (1..=count).map(move |n| Locker {
                carrier: "test".into(),
                code: format!("{code}{n:02}TEST"),
                name: format!("Test locker {n}, {city}"),
                line1: format!("ul. Testowa {n}"),
                line2: String::new(),
                postal_code: format!("{postal}{n:02}"),
                city: city.clone(),
                country: "PL".into(),
                note: (n % 2 == 1).then(|| "test: by the entrance".into()),
            })
        };
        FakePoints(TOWNS.into_iter().flat_map(of_town).collect())
    }
}

/// The letters and digits of a text in lower case, without the accents of Polish letters, composed or not.
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'ą' => 'a',
            'ć' => 'c',
            'ę' => 'e',
            'ł' => 'l',
            'ń' => 'n',
            'ó' => 'o',
            'ś' => 's',
            'ź' | 'ż' => 'z',
            c => c,
        })
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Whether each word starts the postal code, the code or a word of the town, or the words together start a code.
fn fits(locker: &Locker, words: &[String]) -> bool {
    let mut keys = vec![fold(&locker.postal_code), fold(&locker.code)];
    let joined = words.concat();
    if keys.iter().any(|key| key.starts_with(&joined)) {
        return true;
    }
    keys.extend(locker.city.split_whitespace().map(fold));
    words.iter().all(|word| keys.iter().any(|key| key.starts_with(word)))
}

#[async_trait]
impl PointsProvider for FakePoints {
    async fn search(&self, text: &str, limit: usize) -> anyhow::Result<Vec<Locker>> {
        let words: Vec<String> = text.split_whitespace().map(fold).filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let found = self.0.iter().filter(|locker| fits(locker, &words));
        Ok(found.take(limit).cloned().collect())
    }

    async fn find(&self, code: &str) -> anyhow::Result<Option<Locker>> {
        Ok(self.0.iter().find(|l| l.code.eq_ignore_ascii_case(code)).cloned())
    }
}
