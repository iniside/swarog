//! The commits of pushed revisions. `tracker.commits` holds one row per revision a push or a created
//! branch carried to a repository linked to a project (`projects.repository`), keyed on (repository,
//! signature) and written in the delivery transaction that links it (`commit_links::commits_tx`). Its
//! fields come from the push event: `pushed_by` (loreserver's push hint, the only verified actor; a
//! purged pusher is stored NULL and the purge sweep clears a deleted one), `committed_by`,
//! `created_by` and `committed_at` (Lore's revision metadata) and, parsed from the message by
//! `trailers::parse`, the subject, the trailers and what they declare. Every value but `pushed_by` is
//! declared by whoever made the commit and never trusted for authorization. `task_item` is the item
//! `task_key` names in the row's project, NULL for a key of another project or no such item.
//!
//! `seq` orders the rows as they were first seen: a delivery inserts its revisions oldest first, so a
//! newer commit of one push, or of a later push, has a higher `seq`, and a row already there keeps its
//! own. `seen_at` is when the row was written, the same for every row of one delivery.
//!
//! A row already there is left, so `branch` is the first branch seen, except that a row written while
//! its metadata could not be read (`metadata_read` false) is filled by a later delivery that read it.
//! A row goes with its project (`ON DELETE CASCADE`, so `tracker.delete_project` takes it).
//!
//! Lock order of a write: the pusher (`tracker.lock_users`), the project row `FOR KEY SHARE`, the
//! `task_item` rows `FOR KEY SHARE` in id order, then the commit rows; in a delivery it runs after the
//! links (`link_schema.rs`), which take the same user and project first.

pub(crate) const COMMIT_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.commits (
    project_id    uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    repository    text        NOT NULL CONSTRAINT commits_repository_check CHECK (repository ~ '^[0-9a-f]{32}$'),
    signature     text        NOT NULL CONSTRAINT commits_signature_check CHECK (signature ~ '^[0-9a-f]{64}$'),
    branch        text        CONSTRAINT commits_branch_check CHECK (branch ~ '^[0-9a-f]{32}$'),
    pushed_by     uuid,
    committed_by  text        CONSTRAINT commits_committed_by_check CHECK (octet_length(committed_by) BETWEEN 1 AND 256),
    created_by    text        CONSTRAINT commits_created_by_check CHECK (octet_length(created_by) BETWEEN 1 AND 256),
    committed_at  timestamptz,
    subject       text        CONSTRAINT commits_subject_check CHECK (octet_length(subject) BETWEEN 1 AND 256),
    model         text        CONSTRAINT commits_model_check CHECK (octet_length(model) BETWEEN 1 AND 64),
    agent_type    text        CONSTRAINT commits_agent_type_check CHECK (octet_length(agent_type) BETWEEN 1 AND 256),
    session       text        CONSTRAINT commits_session_check CHECK (octet_length(session) BETWEEN 1 AND 256),
    kind          text        CONSTRAINT commits_kind_check CHECK (octet_length(kind) BETWEEN 1 AND 256),
    task_key      text        CONSTRAINT commits_task_key_check CHECK (octet_length(task_key) BETWEEN 1 AND 256),
    task_item     uuid        REFERENCES tracker.items (id) ON DELETE SET NULL,
    plan          text        CONSTRAINT commits_plan_check CHECK (octet_length(plan) BETWEEN 1 AND 256),
    step          text        CONSTRAINT commits_step_check CHECK (octet_length(step) BETWEEN 1 AND 256),
    trailers      jsonb       NOT NULL CONSTRAINT commits_trailers_check CHECK (jsonb_typeof(trailers) = 'array' AND octet_length(trailers::text) <= 8192),
    metadata_read boolean     NOT NULL,
    ref           text        GENERATED ALWAYS AS (repository || ':' || signature) STORED,
    seen_at       timestamptz NOT NULL DEFAULT now(),
    seq           bigint      GENERATED ALWAYS AS IDENTITY,
    CONSTRAINT commits_pkey PRIMARY KEY (repository, signature)
);

COMMENT ON COLUMN tracker.commits.pushed_by IS 'The pusher loreserver named: the only verified actor.';
COMMENT ON COLUMN tracker.commits.committed_by IS 'Lore committed-by, stamped by the Lore client: declared, never verified.';
COMMENT ON COLUMN tracker.commits.created_by IS 'Lore created-by, set by the caller or the Lore client: declared, never verified.';
COMMENT ON COLUMN tracker.commits.committed_at IS 'Lore timestamp, set by the Lore client: declared, never verified.';
COMMENT ON COLUMN tracker.commits.subject IS 'The first line of the message: declared, never verified.';
COMMENT ON COLUMN tracker.commits.model IS 'Model: or the first Co-Authored-By name: declared, never verified.';
COMMENT ON COLUMN tracker.commits.agent_type IS 'Agent: trailer: declared, never verified.';
COMMENT ON COLUMN tracker.commits.session IS 'Claude-Session: trailer: declared, never verified.';
COMMENT ON COLUMN tracker.commits.kind IS 'Kind: trailer: declared, never verified.';
COMMENT ON COLUMN tracker.commits.task_key IS 'Task: trailer, an item key: declared, never verified.';
COMMENT ON COLUMN tracker.commits.task_item IS 'The item task_key names in project_id, if any: declared, never verified.';
COMMENT ON COLUMN tracker.commits.plan IS 'The plan slug of the subject suffix: declared, never verified.';
COMMENT ON COLUMN tracker.commits.step IS 'The step id of the subject suffix: declared, never verified.';
COMMENT ON COLUMN tracker.commits.trailers IS 'The trailer block as [key, value] pairs in order: declared, never verified.';
"#;
