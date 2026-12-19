//! The milestones and duplicate pairs of F2. `tracker.milestones` holds a project's milestones, a title unique per
//! project case-insensitively (`milestones_project_title_idx`), with `version` bumped by every edit and one
//! `tracker.milestone_history` row per change (`{"field": [old, new]}`, as an item's history). An item is on a
//! milestone through a `milestone` link in `tracker.links` (`link_schema.rs`), not a column. `tracker.duplicate_pairs`
//! holds the pairs the weekly scan found, the ordered pair unique per project, and `tracker.dedupe_runs` the last scan
//! of each project. A NULL `created_by`, `actor` or `resolved_by` is a purged user. A project delete takes its
//! milestones, their history, its pairs and its run by `ON DELETE CASCADE`, a pair also with either of its items;
//! `tracker.delete_project` deletes the milestone links with the item ends. The CHECKs repeat `trackerapi`'s caps.

pub(crate) const MILESTONE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.milestones (
    id          uuid        CONSTRAINT milestones_pkey PRIMARY KEY,
    project_id  uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    title       text        NOT NULL CONSTRAINT milestones_title_check CHECK (octet_length(title) BETWEEN 1 AND 255),
    description text        NOT NULL DEFAULT ''
                            CONSTRAINT milestones_description_check CHECK (octet_length(description) <= 4096),
    due_date    date,
    state       text        NOT NULL DEFAULT 'open' CONSTRAINT milestones_state_check CHECK (state IN ('open', 'closed')),
    version     bigint      NOT NULL DEFAULT 1,
    created_by  uuid,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.milestone_history (
    milestone_id uuid        NOT NULL REFERENCES tracker.milestones (id) ON DELETE CASCADE,
    version      bigint      NOT NULL,
    actor        uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT milestone_history_model_check CHECK (octet_length(model) <= 64),
    at           timestamptz NOT NULL DEFAULT now(),
    reason       text        NOT NULL,
    changes      jsonb       NOT NULL CONSTRAINT milestone_history_changes_check CHECK (jsonb_typeof(changes) = 'object'),
    CONSTRAINT milestone_history_pkey PRIMARY KEY (milestone_id, version)
);

-- lower_item is the item with the lower key number; the scan writes each pair once in that order.
CREATE TABLE IF NOT EXISTS tracker.duplicate_pairs (
    id          uuid        CONSTRAINT duplicate_pairs_pkey PRIMARY KEY,
    project_id  uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    lower_item  uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    higher_item uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    similarity  real        NOT NULL CONSTRAINT duplicate_pairs_similarity_check CHECK (similarity BETWEEN 0 AND 1),
    state       text        NOT NULL DEFAULT 'pending'
                            CONSTRAINT duplicate_pairs_state_check CHECK (state IN ('pending', 'dismissed', 'later', 'merged')),
    resolved_by uuid,
    resolved_at timestamptz,
    found_at    timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT duplicate_pairs_distinct_check CHECK (lower_item <> higher_item),
    CONSTRAINT duplicate_pairs_pair_key UNIQUE (project_id, lower_item, higher_item)
);

CREATE TABLE IF NOT EXISTS tracker.dedupe_runs (
    project_id uuid        CONSTRAINT dedupe_runs_pkey PRIMARY KEY REFERENCES tracker.projects (id) ON DELETE CASCADE,
    scanned_at timestamptz NOT NULL
);"#;
