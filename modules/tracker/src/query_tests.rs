//! The parse of a list query and the cursors of its orders, no I/O.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use opsapi::Status;
use trackerapi::{MAX_HANDLE_BYTES, NEGATABLE_FIELDS, SORTS, STATES};

use crate::query::{
    decode_list_cursor, encode_cursor, encode_list_cursor, parse, Position, Query, Sort, FOREIGN_CURSOR, TWO_SORTS,
};
use crate::service::MALFORMED_CURSOR;
use crate::test_support::assert_refused;

#[test]
fn a_negated_token_fills_the_same_field_of_the_exclusions() {
    for field in NEGATABLE_FIELDS {
        let value = if field == "state" { STATES[0] } else { "x" };
        let kept = parse(&format!("{field}:{value}")).unwrap();
        let excluded = parse(&format!("-{field}:{value}")).unwrap();
        assert_ne!(excluded, Query::default(), "{field}");
        assert_eq!(excluded.exclude, kept.keep, "{field}");
        assert_eq!(excluded.keep, kept.exclude, "{field}");
    }
    let quoted = parse("-milestone:\"Ashfall Alpha\" state:open").unwrap();
    assert_eq!(quoted.exclude.milestones, ["Ashfall Alpha"]);
    assert_eq!(quoted.keep.states, ["open"]);
}

#[test]
fn a_negation_checks_its_value_and_refuses_what_it_cannot_exclude() {
    for query in ["-no:area", "-has:area", "-linked:AB-1", "-sort:new", "-colour:red"] {
        let err = parse(query).unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{query}");
        assert!(err.msg.ends_with(&NEGATABLE_FIELDS.join(", ")), "{query}: {}", err.msg);
    }
    assert_refused(
        parse("-state:bogus"),
        Status::Invalid,
        &format!("state: one of {}", STATES.join(", ")),
    );
    assert_refused(parse("-area:"), Status::Invalid, "area: a value is needed");
    assert_refused(
        parse(&format!("-owner:{}", "a".repeat(MAX_HANDLE_BYTES + 1))),
        Status::Invalid,
        &format!("owner: at most {MAX_HANDLE_BYTES} bytes"),
    );
}

#[test]
fn a_dash_before_no_field_name_stays_a_word() {
    let words = ["-word", "-", "--state:open", "-Http:x", "-:x"];
    assert_eq!(parse(&words.join(" ")).unwrap().words, words);
}

#[test]
fn a_query_takes_one_sort_of_the_three() {
    assert_eq!(parse("state:open").unwrap().sort, None);
    for (name, sort) in SORTS.into_iter().zip([Sort::New, Sort::Updated, Sort::Priority]) {
        assert_eq!(parse(&format!("sort:{name}")).unwrap().sort, Some(sort));
    }
    assert_refused(
        parse("sort:oldest"),
        Status::Invalid,
        "sort: one of new, updated, priority",
    );
    for query in ["sort:new sort:priority", "sort:new sort:new"] {
        assert_refused(parse(query), Status::Invalid, TWO_SORTS);
    }
}

#[test]
fn a_cursor_reads_back_only_under_its_own_sort_and_project() {
    const SORTS: [Sort; 3] = [Sort::New, Sort::Updated, Sort::Priority];
    let at = |sort| Position {
        key: if sort == Sort::New { 0 } else { -7 },
        n: 3,
    };
    assert_eq!(encode_list_cursor("p", Sort::New, at(Sort::New)), encode_cursor("p", 3));
    for wrote in SORTS {
        let cursor = encode_list_cursor("p", wrote, at(wrote));
        for reads in SORTS {
            if reads == wrote {
                assert_eq!(decode_list_cursor(&cursor, "p", reads).unwrap(), at(wrote));
                assert_refused(
                    decode_list_cursor(&cursor, "other", reads),
                    Status::Invalid,
                    FOREIGN_CURSOR,
                );
                continue;
            }
            for project in ["p", "other"] {
                assert_refused(
                    decode_list_cursor(&cursor, project, reads),
                    Status::Invalid,
                    MALFORMED_CURSOR,
                );
            }
        }
    }
    for bad in ["p|updated|x|3", "p|updated|-7|0", "p|updated|07|3", "p|updated|3"] {
        assert_refused(
            decode_list_cursor(&URL_SAFE_NO_PAD.encode(bad), "p", Sort::Updated),
            Status::Invalid,
            MALFORMED_CURSOR,
        );
    }
}
