use super::app_config;

#[test]
fn the_monolith_config_rate_limits_by_default() {
    let tls = app::TlsFronts::from_values(|_| None).unwrap();
    assert_eq!(app_config(tls).rate_limit_default, Some((20.0, 40)));
}
