use axum::body::to_bytes;
use axum::http::header;

use super::{attachment, served, type_of, Serve};

#[test]
fn the_type_of_a_file_is_its_extensions_without_case_and_none_for_an_unknown_or_missing_one() {
    assert_eq!(type_of("BTTask_WardenPatrol.cpp"), Some("C++"));
    assert_eq!(type_of("Content/Frost.UMAP"), Some("Unreal level"));
    assert_eq!(type_of("a.tar.zip"), Some("ZIP archive"));
    assert_eq!(type_of("README"), None);
    assert_eq!(type_of(".gitignore"), None);
    assert_eq!(type_of("a.unknownext"), None);
}

#[test]
fn a_download_name_is_ascii_with_quotes_controls_and_other_characters_replaced_and_exact_in_filename_star() {
    assert_eq!(
        attachment("a b.txt"),
        r#"attachment; filename="a b.txt"; filename*=UTF-8''a%20b.txt"#
    );
    assert_eq!(
        attachment("a\"b\\c.txt"),
        r#"attachment; filename="a_b_c.txt"; filename*=UTF-8''a%22b%5Cc.txt"#
    );
    assert_eq!(
        attachment("x\r\ny;.png"),
        r#"attachment; filename="x__y_.png"; filename*=UTF-8''x%0D%0Ay%3B.png"#
    );
    assert_eq!(
        attachment("Łódź.png"),
        r#"attachment; filename="__d_.png"; filename*=UTF-8''%C5%81%C3%B3d%C5%BA.png"#
    );
    assert_eq!(attachment(""), r#"attachment; filename="download"; filename*=UTF-8''"#);
}

#[tokio::test]
async fn raw_text_is_plain_text_raw_binary_and_every_download_octet_stream_all_nosniff() {
    let cases = [
        (Serve::Raw, true, "text/plain; charset=utf-8", None),
        (Serve::Raw, false, "application/octet-stream", None),
        (
            Serve::Download,
            true,
            "application/octet-stream",
            Some(r#"attachment; filename="x.html"; filename*=UTF-8''x.html"#),
        ),
    ];
    for (how, text, content_type, disposition) in cases {
        let response = served(how, "x.html", b"<b>".to_vec(), text);
        let headers = response.headers();
        let value = |name| {
            headers
                .get(name)
                .map(|v: &axum::http::HeaderValue| v.to_str().unwrap().to_string())
        };
        assert_eq!(value(header::CONTENT_TYPE).as_deref(), Some(content_type));
        assert_eq!(value(header::X_CONTENT_TYPE_OPTIONS).as_deref(), Some("nosniff"));
        assert_eq!(value(header::CONTENT_DISPOSITION).as_deref(), disposition);
        assert_eq!(&to_bytes(response.into_body(), 64).await.unwrap()[..], b"<b>");
    }
}
