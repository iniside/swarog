use super::key_from;

#[test]
fn one_trailing_newline_is_dropped() {
    assert_eq!(key_from("abc-key\n").unwrap(), "abc-key");
    assert_eq!(key_from("abc-key\r\n").unwrap(), "abc-key");
    assert_eq!(key_from("abc-key").unwrap(), "abc-key");
}

#[test]
fn an_empty_key_is_refused() {
    for input in ["", "\n", "\r\n", "  \n"] {
        let e = key_from(input).unwrap_err();
        assert!(e.to_string().contains("no Odoo API key"), "{input:?}: {e}");
    }
}

#[tokio::test]
async fn no_kek_is_refused_before_the_database() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    let e = erp::set_odoo_key(&pool, None, "abc-key").await.unwrap_err();
    assert!(format!("{e:#}").contains(erp::SECRETS_KEK_ENV), "{e:#}");
    assert!(!format!("{e:#}").contains("abc-key"), "{e:#}");
}
