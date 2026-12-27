use super::*;

/// An id of one admitted length is accepted at it and refused either side, at an even length
/// too, which a hex decoder alone would accept.
fn exact(probe: impl Fn(usize) -> bool, len: usize) {
    assert!(!probe(len), "{len} bytes must pass the id check");
    for refused in [len + 1, len - 1, len + 2, len - 2] {
        assert!(probe(refused), "{refused} bytes must be refused");
    }
}

#[test]
fn every_id_probe_refuses_around_its_one_admitted_length() {
    exact(conformance_branch_head_repository_rejected, ID_HEX_BYTES);
    exact(conformance_branch_head_branch_rejected, ID_HEX_BYTES);
    exact(conformance_merged_heads_repository_rejected, ID_HEX_BYTES);
    exact(conformance_default_branch_repository_rejected, ID_HEX_BYTES);
    exact(conformance_public_read_repository_rejected, ID_HEX_BYTES);
    exact(conformance_others_may_review_repository_rejected, ID_HEX_BYTES);
    exact(conformance_archive_branch_repository_rejected, ID_HEX_BYTES);
    exact(conformance_archive_branch_branch_rejected, ID_HEX_BYTES);
    exact(conformance_archive_branch_expected_head_rejected, REVISION_HEX_BYTES);
    exact(conformance_merged_heads_head_rejected, REVISION_HEX_BYTES);
    exact(conformance_merged_heads_stop_at_rejected, REVISION_HEX_BYTES);
    exact(conformance_merged_heads_candidate_rejected, REVISION_HEX_BYTES);
    exact(conformance_touched_patterns_repository_rejected, ID_HEX_BYTES);
    exact(conformance_touched_patterns_target_head_rejected, REVISION_HEX_BYTES);
    exact(conformance_touched_patterns_source_head_rejected, REVISION_HEX_BYTES);
    exact(conformance_delete_repository_rejected, ID_HEX_BYTES);
    exact(conformance_members_repository_rejected, ID_HEX_BYTES);
    exact(conformance_reviewer_candidates_repository_rejected, ID_HEX_BYTES);
    exact(conformance_add_member_repository_rejected, ID_HEX_BYTES);
    exact(conformance_change_member_repository_rejected, ID_HEX_BYTES);
    exact(conformance_remove_member_repository_rejected, ID_HEX_BYTES);
    exact(conformance_protect_repository_rejected, ID_HEX_BYTES);
    exact(conformance_set_visibility_repository_rejected, ID_HEX_BYTES);
    exact(conformance_update_details_repository_rejected, ID_HEX_BYTES);
    exact(conformance_pin_repository_rejected, ID_HEX_BYTES);
    exact(conformance_unpin_repository_rejected, ID_HEX_BYTES);
    exact(conformance_set_star_repository_rejected, ID_HEX_BYTES);
    exact(conformance_set_watch_repository_rejected, ID_HEX_BYTES);
    exact(conformance_marks_repository_rejected, ID_HEX_BYTES);
    exact(conformance_locks_repository_rejected, ID_HEX_BYTES);
    exact(conformance_public_locks_repository_rejected, ID_HEX_BYTES);
    exact(conformance_users_repository_rejected, ID_HEX_BYTES);
    exact(conformance_public_users_repository_rejected, ID_HEX_BYTES);
}

/// A capped field passes at its cap and is refused one byte over it.
fn capped(probe: impl Fn(usize) -> bool, cap: usize) {
    assert!(!probe(cap), "{cap} bytes must pass");
    assert!(probe(cap + 1), "{} bytes must be refused", cap + 1);
}

#[test]
fn every_user_probe_refuses_one_byte_over_its_cap() {
    capped(conformance_others_may_review_user_rejected, MAX_USER_ID_BYTES);
    capped(conformance_touched_patterns_pattern_rejected, MAX_PATH_PATTERN_BYTES);
    capped(conformance_touched_patterns_pattern_count_rejected, MAX_PATH_PATTERNS);
    capped(conformance_create_name_rejected, MAX_NAME_BYTES);
    capped(conformance_create_description_rejected, MAX_DESCRIPTION_BYTES);
    capped(conformance_delete_confirm_name_rejected, MAX_NAME_BYTES);
    capped(conformance_list_cursor_rejected, MAX_CURSOR_BYTES);
    capped(conformance_public_search_query_rejected, MAX_QUERY_BYTES);
    capped(conformance_public_search_topic_rejected, MAX_TOPIC_BYTES);
    capped(conformance_public_search_cursor_rejected, MAX_CURSOR_BYTES);
    capped(conformance_update_details_description_rejected, MAX_DESCRIPTION_BYTES);
    capped(conformance_update_details_topic_rejected, MAX_TOPIC_BYTES);
    capped(conformance_update_details_topic_count_rejected, MAX_TOPICS);
    capped(
        conformance_update_details_shown_description_rejected,
        MAX_DESCRIPTION_BYTES,
    );
    capped(conformance_update_details_shown_topic_rejected, MAX_TOPIC_BYTES);
    capped(conformance_update_details_shown_topic_count_rejected, MAX_TOPICS);
    capped(conformance_add_member_handle_rejected, MAX_HANDLE_BYTES);
    capped(conformance_add_member_role_rejected, MAX_ROLE_BYTES);
    capped(conformance_change_member_user_rejected, MAX_USER_ID_BYTES);
    capped(conformance_change_member_role_rejected, MAX_ROLE_BYTES);
    capped(conformance_change_member_shown_role_rejected, MAX_ROLE_BYTES);
    capped(conformance_remove_member_user_rejected, MAX_USER_ID_BYTES);
    capped(conformance_remove_member_shown_role_rejected, MAX_ROLE_BYTES);
    capped(conformance_protect_branch_rejected, MAX_BRANCH_NAME_BYTES);
    capped(conformance_locks_branch_rejected, MAX_BRANCH_NAME_BYTES);
    capped(conformance_locks_cursor_rejected, MAX_CURSOR_BYTES);
    capped(conformance_activity_cursor_rejected, MAX_CURSOR_BYTES);
    capped(conformance_my_locks_cursor_rejected, MAX_CURSOR_BYTES);
    capped(conformance_public_locks_branch_rejected, MAX_BRANCH_NAME_BYTES);
    capped(conformance_public_locks_cursor_rejected, MAX_CURSOR_BYTES);
    capped(conformance_users_id_rejected, MAX_USER_ID_BYTES);
    capped(conformance_users_id_count_rejected, MAX_USER_IDS);
    assert!(conformance_users_id_rejected(0), "an empty user id must be refused");
    capped(conformance_public_users_id_rejected, MAX_USER_ID_BYTES);
    capped(conformance_public_users_id_count_rejected, MAX_USER_IDS);
    assert!(
        conformance_public_users_id_rejected(0),
        "an empty public user id must be refused"
    );
}

#[test]
fn every_merge_probe_refuses_around_its_cap() {
    for field in ["repository", "source_branch", "target_branch"] {
        exact(|len| conformance_build_merge_rejected(field, len), ID_HEX_BYTES);
        exact(|len| conformance_push_merge_rejected(field, len), ID_HEX_BYTES);
    }
    exact(
        |len| conformance_build_merge_rejected("source_head", len),
        REVISION_HEX_BYTES,
    );
    for field in ["revision", "target_head"] {
        exact(|len| conformance_push_merge_rejected(field, len), REVISION_HEX_BYTES);
    }
    for (field, cap) in [("person", MAX_USER_ID_BYTES), ("token", MAX_REPOSITORY_TOKEN_BYTES)] {
        capped(|len| conformance_build_merge_rejected(field, len), cap);
        capped(|len| conformance_push_merge_rejected(field, len), cap);
    }
    capped(
        |len| conformance_build_merge_rejected("message", len),
        MAX_MERGE_MESSAGE_BYTES,
    );
}

#[test]
fn every_update_probe_refuses_around_its_cap() {
    for field in ["repository", "branch", "from_branch"] {
        exact(|len| conformance_build_update_rejected(field, len), ID_HEX_BYTES);
    }
    for field in ["repository", "branch"] {
        exact(|len| conformance_push_update_rejected(field, len), ID_HEX_BYTES);
    }
    exact(|len| conformance_build_update_rejected("head", len), REVISION_HEX_BYTES);
    for field in ["head", "revision"] {
        exact(|len| conformance_push_update_rejected(field, len), REVISION_HEX_BYTES);
    }
    for (field, cap) in [("person", MAX_USER_ID_BYTES), ("token", MAX_REPOSITORY_TOKEN_BYTES)] {
        capped(|len| conformance_build_update_rejected(field, len), cap);
        capped(|len| conformance_push_update_rejected(field, len), cap);
        assert!(
            conformance_build_update_rejected(field, 0),
            "an empty {field} is refused"
        );
        assert!(
            conformance_push_update_rejected(field, 0),
            "an empty {field} is refused"
        );
    }
    capped(
        |len| conformance_build_update_rejected("message", len),
        MAX_MERGE_MESSAGE_BYTES,
    );
    assert!(
        conformance_build_update_rejected("message", 0),
        "an empty message is refused"
    );
}

#[test]
fn every_change_probe_refuses_around_its_cap() {
    type Probe = fn(&str, usize) -> bool;
    let create: Probe = conformance_create_branch_rejected;
    let (build, push, commit): (Probe, Probe, Probe) = (
        conformance_build_change_rejected,
        conformance_push_change_rejected,
        conformance_commit_change_rejected,
    );
    for (probe, field, len) in [
        (create, "repository", ID_HEX_BYTES),
        (create, "branch", ID_HEX_BYTES),
        (create, "parent", ID_HEX_BYTES),
        (create, "start", REVISION_HEX_BYTES),
        (build, "repository", ID_HEX_BYTES),
        (build, "branch", ID_HEX_BYTES),
        (build, "head", REVISION_HEX_BYTES),
        (build, "parent", ID_HEX_BYTES),
        (build, "hash", REVISION_HEX_BYTES),
        (build, "file", ID_HEX_BYTES),
        (push, "repository", ID_HEX_BYTES),
        (push, "branch", ID_HEX_BYTES),
        (push, "head", REVISION_HEX_BYTES),
        (push, "revision", REVISION_HEX_BYTES),
        (commit, "repository", ID_HEX_BYTES),
        (commit, "branch", ID_HEX_BYTES),
        (commit, "head", REVISION_HEX_BYTES),
    ] {
        exact(|at| probe(field, at), len);
    }
    for (probe, field, cap) in [
        (create, "person", MAX_USER_ID_BYTES),
        (create, "token", MAX_REPOSITORY_TOKEN_BYTES),
        (create, "name", MAX_BRANCH_NAME_BYTES),
        (build, "person", MAX_USER_ID_BYTES),
        (build, "token", MAX_REPOSITORY_TOKEN_BYTES),
        (build, "message", MAX_MERGE_MESSAGE_BYTES),
        (build, "files", MAX_CHANGE_FILES),
        (build, "path", MAX_CHANGE_PATH_BYTES),
        (push, "person", MAX_USER_ID_BYTES),
        (push, "token", MAX_REPOSITORY_TOKEN_BYTES),
        (commit, "token", MAX_REPOSITORY_TOKEN_BYTES),
        (commit, "message", MAX_COMMIT_MESSAGE_BYTES),
        (commit, "files", MAX_CHANGE_FILES),
        (commit, "path", MAX_CHANGE_PATH_BYTES),
    ] {
        capped(|at| probe(field, at), cap);
        assert!(probe(field, 0), "an empty {field} is refused");
    }
}

#[test]
fn the_invoke_input_probe_refuses_one_byte_over_the_cap() {
    assert!(!conformance_cp_invoke_input_rejected(CP_INVOKE_INPUT_VALUE_BYTES));
    assert!(conformance_cp_invoke_input_rejected(CP_INVOKE_INPUT_VALUE_BYTES + 1));
}

#[test]
fn the_candidate_count_probe_refuses_one_over_the_cap() {
    assert!(!conformance_merged_heads_candidate_count_rejected(MAX_CANDIDATES));
    assert!(conformance_merged_heads_candidate_count_rejected(MAX_CANDIDATES + 1));
}

#[test]
fn every_suggestion_probe_refuses_around_its_cap() {
    let probe = |field: &'static str| move |len| conformance_build_suggestion_rejected(field, len);
    exact(probe("repository"), ID_HEX_BYTES);
    exact(probe("branch"), ID_HEX_BYTES);
    exact(probe("head"), REVISION_HEX_BYTES);
    exact(probe("seen"), REVISION_HEX_BYTES);
    capped(probe("person"), MAX_USER_ID_BYTES);
    capped(probe("token"), MAX_REPOSITORY_TOKEN_BYTES);
    capped(probe("path"), MAX_CHANGE_PATH_BYTES);
    capped(probe("message"), MAX_MERGE_MESSAGE_BYTES);
}
