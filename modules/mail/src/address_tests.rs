use std::time::Duration;

use crate::address::{envelope_address, parse_address};
use crate::providers::{Outgoing, SendError, Sender as _};
use crate::smtp::SmtpSender;

/// `emailaddress` writes its rule without lettre, so a sender may accept an address only this crate's parser
/// would refuse, after the order or the account has it. Every character is tried where the rule reads it.
#[test]
fn the_transport_parses_every_address_the_shared_rule_accepts() {
    let accepted = |address: &str| {
        let ok = emailaddress::is_email(address);
        assert!(
            !ok || envelope_address(address).is_ok(),
            "lettre refuses {address:?}, which emailaddress accepts"
        );
        ok
    };
    for c in (0..=0x2_ffff).filter_map(char::from_u32) {
        for address in [
            format!("a{c}b@x.io"),
            format!("{c}@x.io"),
            format!("a@x{c}y.io"),
            format!("a@{c}.io"),
        ] {
            accepted(&address);
        }
    }
    let (local, label) = ("l".repeat(64), "d".repeat(63));
    let longest = format!("{local}@{label}.{label}.{label}.{}", "d".repeat(61));
    assert!(accepted(&longest) && longest.len() <= mailevents::MAX_ADDRESS_BYTES);
    let mapped = (1..=90).filter(|n| accepted(&format!("a@{}io", "é.".repeat(*n))));
    assert!(mapped.count() > 0, "internationalised domains are accepted");
}

/// Both addresses parse in the transport, so only the shared rule refuses them.
#[tokio::test]
async fn an_address_only_the_transport_takes_is_refused_as_new_input_and_sent_from_an_old_row() {
    let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = gone.local_addr().unwrap().port();
    drop(gone);
    let relay =
        SmtpSender::plaintext_for_tests("127.0.0.1", port, "noreply@example.com", Duration::from_secs(5)).unwrap();
    for old in ["jan@[10.0.0.1]", "\"jan k\"@example.com"] {
        assert_eq!(parse_address(old).unwrap_err(), "is not a routable address");
        let sent = relay
            .send(&Outgoing {
                from: "noreply@example.com",
                to: old,
                subject: "s",
                body: "b",
                kind: "k",
            })
            .await;
        assert!(
            matches!(sent, Err(SendError::Infra(_))),
            "{old} must reach the dial, got {sent:?}"
        );
    }
}

#[test]
fn the_recipient_cap_refuses_one_byte_over_and_not_at_it() {
    use crate::conformance::conformance_recipient_rejected as over_cap;
    let cap = mailevents::MAX_ADDRESS_BYTES;
    assert!(!over_cap(cap) && over_cap(cap + 1));
}
