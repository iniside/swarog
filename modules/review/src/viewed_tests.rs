//! `viewed` and `viewed_files`: marks, the cap and the paging.

use super::*;

#[test]
fn file_cursor_round_trips_and_refuses_a_file_no_mark_can_hold() {
    let longest = "p".repeat(MAX_FILE_BYTES);
    let cursor = encode_file_cursor(&longest);
    assert!(
        cursor.len() <= MAX_VIEWED_CURSOR_BYTES,
        "a MAX_FILE_BYTES path's cursor fits its cap"
    );
    assert_eq!(decode_file_cursor(&cursor).unwrap(), Some(longest));
    assert_eq!(decode_file_cursor("").unwrap(), None);

    let over = decode_file_cursor(&"a".repeat(MAX_VIEWED_CURSOR_BYTES + 1)).unwrap_err();
    assert_eq!(
        (over.status, over.msg),
        (Status::Invalid, cursor_over_cap(MAX_VIEWED_CURSOR_BYTES))
    );
    let too_long = encode_file_cursor(&"p".repeat(MAX_FILE_BYTES + 1));
    for bad in [too_long, encode_file_cursor("a\0b"), "!!".to_string(), "/w".to_string()] {
        let e = decode_file_cursor(&bad).unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, MALFORMED_CURSOR), "{bad}");
    }
}

#[tokio::test]
async fn viewed_marks_replaces_and_unmarks_a_file() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, stranger) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        mark(&f, &author, &mr.id, "src/a.rs", &rev('a'), 1).await.unwrap();
        mark(&f, &author, &mr.id, "src/a.rs", &rev('b'), 1).await.unwrap();
        let page = viewed_page(&f, &author, &mr.id, "", 0).await.unwrap();
        assert_eq!(
            page.items,
            vec![ViewedFile {
                file: "src/a.rs".into(),
                revision: rev('b')
            }],
            "a re-mark replaces the revision"
        );
        mark(&f, &author, &mr.id, "src/a.rs", &rev('c'), 0).await.unwrap();
        assert!(viewed_page(&f, &author, &mr.id, "", 0).await.unwrap().items.is_empty());
        mark(&f, &author, &mr.id, "src/a.rs", &rev('c'), 0)
            .await
            .expect("removing an absent mark is Ok");

        for viewed in [1, 0] {
            for revision in [
                String::new(),
                "a".repeat(REVISION_LEN - 1),
                "a".repeat(REVISION_LEN + 1),
                "A".repeat(REVISION_LEN),
            ] {
                let result = mark(&f, &author, &mr.id, "src/a.rs", &revision, viewed).await;
                assert_eq!(
                    result.unwrap_err().status,
                    Status::Invalid,
                    "revision {revision:?} with viewed {viewed}"
                );
            }
        }
        let bad = [
            (String::new(), 1, "an empty file"),
            ("f".repeat(MAX_FILE_BYTES + 1), 1, "a file over the cap"),
            ("a\0b".to_string(), 1, "a NUL in the file"),
            ("src/a.rs".to_string(), 2, "viewed 2"),
            ("src/a.rs".to_string(), -1, "viewed -1"),
        ];
        for (file, viewed, what) in bad {
            assert_eq!(
                mark(&f, &author, &mr.id, &file, &rev('a'), viewed)
                    .await
                    .unwrap_err()
                    .status,
                Status::Invalid,
                "{what}"
            );
        }
        mark(&f, &author, &mr.id, &"f".repeat(MAX_FILE_BYTES), &rev('a'), 1)
            .await
            .expect("a file at the cap");
        assert_err(
            mark(&f, &stranger, &mr.id, "src/a.rs", &rev('a'), 1).await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "a stranger",
        );
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            for viewed in [1, 0] {
                let result = mark(&f, &author, &mr.id, "src/b.rs", &rev('a'), viewed).await;
                assert_err(result, Status::Conflict, NOT_OPEN, state);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_new_mark_past_max_viewed_files_is_conflict() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO review.viewed_files (merge_request_id, user_id, file, revision) \
             SELECT $1::uuid, $2, 'f' || lpad(g::text, 5, '0'), $3 FROM generate_series(1, $4) AS g",
        )
        .bind(&mr.id)
        .bind(&author)
        .bind(rev('a'))
        .bind(MAX_VIEWED_FILES as i32)
        .execute(&p)
        .await
        .unwrap();
        assert_err(
            mark(&f, &author, &mr.id, "zz", &rev('a'), 1).await,
            Status::Conflict,
            VIEWED_FULL,
            "a new mark at the cap",
        );
        mark(&f, &author, &mr.id, "f00001", &rev('b'), 1)
            .await
            .expect("a re-mark at the cap is not Conflict");
        mark(&f, &reader, &mr.id, "zz", &rev('a'), 1)
            .await
            .expect("the cap is per user");
        mark(&f, &author, &mr.id, "f00002", &rev('a'), 0).await.unwrap();
        mark(&f, &author, &mr.id, "zz", &rev('a'), 1)
            .await
            .expect("an unmark frees a place");
    })
    .await;
}

#[tokio::test]
async fn viewed_files_pages_only_the_callers_marks_in_byte_order() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader, stranger) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let longest = "m".repeat(MAX_FILE_BYTES);
        for file in ["n", "b", longest.as_str(), "a", "B"] {
            mark(&f, &author, &mr.id, file, &rev('a'), 1).await.unwrap();
        }
        mark(&f, &reader, &mr.id, "c", &rev('a'), 1).await.unwrap();

        let first = viewed_page(&f, &author, &mr.id, "", 4).await.unwrap();
        assert_eq!(
            files(&first),
            vec!["B".to_string(), "a".into(), "b".into(), longest.clone()]
        );
        assert_eq!(
            decode_file_cursor(&first.next_cursor).unwrap(),
            Some(longest.clone()),
            "the cursor holds the longest path"
        );
        let second = viewed_page(&f, &author, &mr.id, &first.next_cursor, 4).await.unwrap();
        assert_eq!(files(&second), vec!["n".to_string()]);
        assert!(second.next_cursor.is_empty());
        assert_eq!(
            files(&viewed_page(&f, &reader, &mr.id, "", 0).await.unwrap()),
            vec!["c".to_string()]
        );

        assert_err(
            viewed_page(&f, &stranger, &mr.id, "", 0).await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "a stranger",
        );
        assert_err(
            viewed_page(&f, &author, ID, "", 0).await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "no merge request",
        );
        let over = viewed_page(&f, &author, &mr.id, &"!".repeat(MAX_VIEWED_CURSOR_BYTES + 1), 0).await;
        assert_err(
            over,
            Status::Invalid,
            &cursor_over_cap(MAX_VIEWED_CURSOR_BYTES),
            "a cursor one byte over its cap",
        );
        assert_err(
            viewed_page(&f, &author, &mr.id, "!!", 0).await,
            Status::Invalid,
            MALFORMED_CURSOR,
            "a malformed cursor",
        );
        assert_eq!(
            viewed_page(&f, &author, &mr.id, "", -1).await.unwrap_err().status,
            Status::Invalid
        );
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            assert_eq!(
                viewed_page(&f, &author, &mr.id, "", 0).await.unwrap().items.len(),
                5,
                "readable when {state}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn viewed_files_limit_defaults_and_clamps() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO review.viewed_files (merge_request_id, user_id, file, revision) \
             SELECT $1::uuid, $2, 'f' || lpad(g::text, 5, '0'), $3 FROM generate_series(1, $4) AS g",
        )
        .bind(&mr.id)
        .bind(&author)
        .bind(rev('a'))
        .bind(MAX_PAGE_LIMIT as i32 + 1)
        .execute(&p)
        .await
        .unwrap();
        let default = viewed_page(&f, &author, &mr.id, "", 0).await.unwrap();
        assert_eq!(default.items.len() as i64, DEFAULT_PAGE_LIMIT);
        assert!(!default.next_cursor.is_empty());
        let clamped = viewed_page(&f, &author, &mr.id, "", MAX_PAGE_LIMIT * 10).await.unwrap();
        assert_eq!(clamped.items.len() as i64, MAX_PAGE_LIMIT);
        let rest = viewed_page(&f, &author, &mr.id, &clamped.next_cursor, 0).await.unwrap();
        assert_eq!(files(&rest), vec![format!("f{:05}", MAX_PAGE_LIMIT + 1)]);
    })
    .await;
}
