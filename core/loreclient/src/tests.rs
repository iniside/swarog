use std::time::Duration;

use super::*;

const TOKEN: &str = "header.secret-payload.signature";

fn credentials() -> Credentials {
    Credentials::new("person@repository", TOKEN).expect("credentials")
}

#[test]
fn only_a_lore_address_with_host_and_port_is_a_server() {
    for url in ["lore://127.0.0.1:41337", "lores://lore.example:443", "lore://[::1]:1"] {
        assert_eq!(Server::new(url).expect(url).url(), url);
    }
    for url in [
        "",
        "127.0.0.1:41337",
        "http://127.0.0.1:41337",
        "uds://x:1",
        "lore://127.0.0.1",
        "lore://:41337",
        "lore://user@host:41337",
        "lore://host:41337/repository",
        "lore://host:99999",
    ] {
        assert!(matches!(Server::new(url), Err(Error::Address(_))), "{url}");
    }
}

#[test]
fn credentials_need_a_label_and_a_token_and_never_print_the_token() {
    assert!(Credentials::new("", TOKEN).is_err());
    assert!(Credentials::new("person", "").is_err());
    assert!(!format!("{:?}", credentials()).contains("secret-payload"));
}

#[test]
fn every_variable_of_lore_is_refused_and_ours_are_not() {
    for &name in REFUSED_VARIABLES {
        assert_eq!(refused_variable(&|set| set == name), Some(name));
    }
    assert_eq!(REFUSED_VARIABLES.len(), 31);
    for ours in ["LORE_GRPC_URL", "LORE_AUDIENCE", "LORE_ALLOCATOR"] {
        assert_eq!(refused_variable(&|set| set == ours), None, "{ours}");
    }
}

#[test]
fn an_error_text_loses_the_token() {
    assert_eq!(without(TOKEN, &format!("bad {TOKEN}!")), "bad <token>!");
}

/// A server that answers nothing: the failure is by name, holds no token, and neither the panic
/// hook nor the working directory is changed by the first open.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_open_names_the_failure_and_leaves_the_process_alone() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = silent.local_addr().expect("address").port();
    drop(silent);
    let hooked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = hooked.clone();
    panic::set_hook(Box::new(move |_| seen.store(true, std::sync::atomic::Ordering::SeqCst)));
    let before = entries();

    let server = Server::new(&format!("lore://127.0.0.1:{port}")).expect("server");
    let opened = tokio::time::timeout(Duration::from_secs(60), server.open([7; 16], credentials()))
        .await
        .expect("an answer");

    let Err(e) = opened else {
        panic!("opened a server that is not there")
    };
    assert!(matches!(e, Error::Unavailable(_)), "{e:?}");
    assert!(!format!("{e} {e:?}").contains("secret-payload"));
    assert_eq!(entries(), before);
    let _ = std::thread::spawn(|| panic!("for the hook")).join();
    assert!(
        hooked.load(std::sync::atomic::Ordering::SeqCst),
        "Lore replaced the panic hook"
    );
}

fn entries() -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(".")
        .expect("working directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    names.sort();
    names
}

/// Against a stock loreserver: `scripts/lore-live-test/loreserver.sh loreclient`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_answers_a_branch_head() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name}"));
    let server = Server::new(&var("LORE_TEST_LORE_URL")).expect("server");
    let id: [u8; 16] = unhex(&var("LORE_TEST_REPOSITORY_ID"))
        .try_into()
        .expect("repository id");
    let token = Credentials::new("reader@live", var("LORE_TEST_READ_TOKEN")).expect("credentials");

    let repository = server.open(id, token).await.expect("open");
    let branch = repository.branch_head("main").await.expect("branch head");
    assert_eq!(branch.head.to_vec(), unhex(&var("LORE_TEST_HEAD")));
    assert!(matches!(
        repository.branch_head("absent").await,
        Err(Error::NotFound(_))
    ));

    let bad = Credentials::new("nobody@live", TOKEN).expect("credentials");
    let refused = match server.open(id, bad).await {
        Ok(repository) => repository.branch_head("main").await.map(|_| ()),
        Err(e) => Err(e),
    };
    let e = refused.expect_err("a token that is no token");
    assert!(matches!(e, Error::Refused(_)), "{e:?}");
    assert!(!format!("{e} {e:?}").contains("secret-payload"));
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}
