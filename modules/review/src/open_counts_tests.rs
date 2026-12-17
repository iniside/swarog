//! `open_counts`: the counts per readable repository, the ids left out, and the checks before authz.

use super::*;

fn counted(pairs: &[(&str, i64)]) -> Vec<RepositoryCount> {
    let mut counts: Vec<RepositoryCount> = pairs
        .iter()
        .map(|(repository, open)| RepositoryCount {
            repository: repository.to_string(),
            open: *open,
        })
        .collect();
    counts.sort_by(|x, y| x.repository.cmp(&y.repository));
    counts
}

async fn open_counts_as(f: &Fixture, caller: &str, repositories: &[&str]) -> Result<Vec<RepositoryCount>, Error> {
    f.svc
        .open_counts(
            Identity::user(caller),
            repositories.iter().map(|r| r.to_string()).collect(),
        )
        .await
}

#[tokio::test]
async fn open_counts_answer_each_readable_repository_once_and_leave_out_the_rest() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (a, b, c, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let (author, reader, global) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![a.clone(), b.clone(), c.clone()], async move {
        for repository in [&a, &b, &c] {
            f.authz.grant_write(&author, repository);
        }
        f.authz.grant_read(&reader, &a);
        f.authz.grant_read(&reader, &b);
        f.authz.grant_global_read(&global);
        f.directory.insert(&author, "Ann#0001");
        create_with(&f, &author, &a, &target, 0, &[]).await;
        create_with(&f, &author, &a, &target, 1, &[]).await;
        let closed = create_with(&f, &author, &a, &target, 0, &[]).await;
        set_state(&p, &closed.id, "closed").await;
        create_with(&f, &author, &c, &target, 0, &[]).await;

        // c is unreadable to the reader: left out, not an error; b has none open: 0; a asked twice: once.
        let answer = open_counts_as(&f, &reader, &[&c, &b, &a, &a]).await.unwrap();
        assert_eq!(answer, counted(&[(&a, 2), (&b, 0)]));
        assert_eq!(open_counts_as(&f, &reader, &[&c]).await.unwrap(), Vec::new());

        // A global read (`Resources::All`) binds every asked id, one with no merge request at all too.
        let unknown = lore_id();
        let answer = open_counts_as(&f, &global, &[&a, &b, &c, &unknown]).await.unwrap();
        assert_eq!(answer, counted(&[(&a, 2), (&b, 0), (&c, 1), (&unknown, 0)]));
    })
    .await;
}

#[tokio::test]
async fn open_counts_check_the_count_then_each_id_before_authz() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let caller = user();
    f.authz.set_mode(AuthzMode::Down);

    // An empty list asks authz nothing.
    assert_eq!(open_counts_as(&f, &caller, &[]).await.unwrap(), Vec::new());

    let over: Vec<String> = (0..=MAX_COUNTED_REPOSITORIES).map(|i| format!("{i:032x}")).collect();
    let over: Vec<&str> = over.iter().map(String::as_str).collect();
    assert_err(
        open_counts_as(&f, &caller, &over).await,
        Status::Invalid,
        "at most",
        "one id past the cap",
    );
    let mut malformed_and_over = over.clone();
    malformed_and_over[0] = "not-hex";
    assert_err(
        open_counts_as(&f, &caller, &malformed_and_over).await,
        Status::Invalid,
        "at most",
        "the count first",
    );

    let id = lore_id();
    for bad in ["", "ABCDEF0123456789ABCDEF0123456789", &id[..31]] {
        assert_err(
            open_counts_as(&f, &caller, &[id.as_str(), bad]).await,
            Status::Invalid,
            "lowercase hex",
            bad,
        );
    }
    assert_err(
        open_counts_as(&f, &caller, &over[..MAX_COUNTED_REPOSITORIES]).await,
        Status::Unavailable,
        "",
        "at the cap",
    );
}
