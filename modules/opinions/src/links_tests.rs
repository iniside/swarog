use super::has_link;

#[test]
fn a_link_or_an_address_is_found() {
    for text in [
        "https://example.test/x",
        "zobacz http://10.0.0.1",
        "ftp://x",
        "www.przyklad",
        "WWW.Przyklad.Test",
        "Kupcie na example.com!",
        "taniej w (example.pl)",
        "Example.COM",
        "sklep.example.co.uk",
        "example.com.Polecam",
        "example.com/koszyk?a=1",
        "example.com:8080",
        "example.com-tanio",
        "przykład.pl",
        "jan@example.com",
        "jan@firma.tech",
        "jan.nowak@poczta.firma.travel",
        "jan＠firma.\u{200b}tech",
        "EXAMPLE.PL",
        "example.eu",
        "taniej.shop",
        "taniej.shop.",
        "Taniej.Shop/x",
        "youtu.be/abc",
        "t.me/grupa",
        "bit.ly/3x",
        "x.xn--p1ai",
        "example[.]com",
        "example(.)com",
    ] {
        assert!(has_link(text), "{text:?}");
    }
}

#[test]
fn odd_characters_do_not_hide_a_link() {
    for text in [
        "exam\u{200b}ple.c\u{200b}om",
        "example.\u{ad}com",
        "example\u{2060}.com",
        "example.c\u{fe0f}om",
        "example.c\u{34f}om",
        "example.co\u{3164}m",
        "example.c\u{e0061}om",
        "example.\u{200a}com",
        "example.c\u{323}om",
        "example．com",
        "example。com",
        "example․com",
        "example·com",
        "ｅｘａｍｐｌｅ.ｃｏｍ",
        "example.ⓒⓞⓜ",
        "example.𝐜𝐨𝐦",
        "example.соm",
        "example.рl",
        "https：／／example",
        "https:\u{2215}\u{2215}example",
        "h\u{200d}ttps:/\u{200d}/example",
        "ｗｗｗ.przyklad",
    ] {
        assert!(has_link(text), "{text:?} {}", text.escape_unicode());
    }
}

#[test]
fn ordinary_writing_is_no_link() {
    for text in [
        "",
        "Jack 3.5mm, 2.5l i 1.5kg.",
        "np. taki, m.in. ten, itd.",
        "np.taki sam, tj.dobry",
        "Super.Polecam",
        "Polecam.do tego tani",
        "Jest ok.To drugi raz.Co dalej",
        "Dobre.Online kupione bez problemu",
        "Great.Shop again soon",
        "Super.cena/jakość na piątkę",
        "Stosunek cena/jakość 5/5, 24/7",
        "rozm.XL/XXL",
        "Kupione 12.05.br.",
        "W maju.br. kupione",
        "rozm.EU 42",
        "rozm.UK 8",
        "Buty rozm.eu 42",
        "rozm.PL 38, 42.EU",
        "2 szt. @ 5.50 zł, polecam @sklep.Super",
        "Dotarło 12.12.2025 o 10:30, cena 1.299,99",
        "Wersja 1.2.3.4",
        "Sp. z o.o., s.c., S.A.",
        "Średnio :// i tyle :/",
        "wow...com i ...pl",
        "Tak... Polecam!",
        "Uwaga: //",
        "Świetne ❤\u{fe0f} 5★",
        "½ ceny",
        "Дуже добре. Рекомендую",
        "comfort.comfortable",
    ] {
        assert!(!has_link(text), "{text:?}");
    }
}
