use super::*;

/// An id of one admitted length is accepted at it and refused one byte either side.
fn exact(probe: fn(usize) -> bool, len: usize) {
    assert!(!probe(len), "{len} bytes must pass the id check");
    assert!(probe(len + 1), "{} bytes must be refused", len + 1);
    assert!(probe(len - 1), "{} bytes must be refused", len - 1);
}

#[test]
fn every_id_probe_refuses_around_its_one_admitted_length() {
    exact(conformance_branch_head_repository_rejected, ID_HEX_BYTES);
    exact(conformance_branch_head_branch_rejected, ID_HEX_BYTES);
    exact(conformance_merged_heads_repository_rejected, ID_HEX_BYTES);
    exact(conformance_merged_heads_head_rejected, REVISION_HEX_BYTES);
    exact(conformance_merged_heads_stop_at_rejected, REVISION_HEX_BYTES);
    exact(conformance_merged_heads_candidate_rejected, REVISION_HEX_BYTES);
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
