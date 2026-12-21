pub(crate) const ROADMAP_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.roadmaps (
    id          uuid        CONSTRAINT roadmaps_pkey PRIMARY KEY,
    project_id  uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    name        text        NOT NULL CONSTRAINT roadmaps_name_check CHECK (octet_length(name) BETWEEN 1 AND 255),
    description text        NOT NULL DEFAULT ''
                            CONSTRAINT roadmaps_description_check CHECK (octet_length(description) <= 4096),
    state       text        NOT NULL DEFAULT 'open' CONSTRAINT roadmaps_state_check CHECK (state IN ('open', 'archived')),
    version     bigint      NOT NULL DEFAULT 1,
    created_by  uuid,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.roadmap_history (
    roadmap_id   uuid        NOT NULL REFERENCES tracker.roadmaps (id) ON DELETE CASCADE,
    version      bigint      NOT NULL,
    actor        uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT roadmap_history_model_check CHECK (octet_length(model) <= 64),
    at           timestamptz NOT NULL DEFAULT now(),
    reason       text        NOT NULL,
    changes      jsonb       NOT NULL CONSTRAINT roadmap_history_changes_check CHECK (jsonb_typeof(changes) = 'object'),
    CONSTRAINT roadmap_history_pkey PRIMARY KEY (roadmap_id, version)
);"#;
