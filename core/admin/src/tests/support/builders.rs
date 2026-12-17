//! Builders for the declarative model a test feeds its fakes: manifests, contributions, declarations, cells, rows, forms and tiles.

use super::*;

pub(in crate::tests) fn contribution(id: &str, point: Point, min_role: Role) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point,
        order: 0,
        title: id.to_string(),
        icon: String::new(),
        min_role,
        cache_ttl_s: None,
        deadline_ms: 0,
        readonly: None,
    }
}

pub(in crate::tests) fn list_column(id: &str, kind: &str, label: &str, min_role: Role, order: i32) -> ContributionDecl {
    let point = Point::EntityListColumn {
        kind: kind.to_string(),
        label: label.to_string(),
        align: Align::Left,
    };
    ContributionDecl {
        order,
        ..contribution(id, point, min_role)
    }
}

pub(in crate::tests) fn module(
    name: &str,
    contributions: Vec<ContributionDecl>,
    actions: Vec<ActionDecl>,
    writes: bool,
) -> Manifest {
    Manifest {
        module: name.to_string(),
        contributions,
        actions,
        writes,
        ..Manifest::default()
    }
}

pub(in crate::tests) fn action_decl(id: &str, point: ActionPoint, implemented: bool) -> ActionDecl {
    ActionDecl {
        id: id.to_string(),
        point,
        label: id.to_string(),
        icon: String::new(),
        order: 0,
        danger: false,
        multi: false,
        min_role: Role::Viewer,
        then: Then::Invoke,
        implemented,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: false,
    }
}

pub(in crate::tests) fn text(value: &str) -> Cell {
    Cell {
        kind: CellKind::Text,
        value: value.to_string(),
        tone: None,
        link: None,
        bar: None,
        more: Vec::new(),
        row: false,
        label: None,
    }
}

pub(in crate::tests) fn table_row(entity: Option<(&str, &str)>, name: &str) -> Row {
    Row {
        entity: entity.map(|(kind, id)| EntityRef {
            kind: kind.to_string(),
            id: id.to_string(),
        }),
        cells: vec![text(name), text("active")],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

/// A two-column table whose `user` list columns go after its first column.
pub(in crate::tests) fn users_table(rows: Vec<Row>) -> Primitive {
    let column = |key: &str, label: &str| controlplane::Column {
        key: key.to_string(),
        label: label.to_string(),
        kind: CellKind::Text,
        sortable: false,
        align: Align::Left,
        sorted: None,
        wrap: false,
    };
    Primitive::DataTable(DataTable {
        columns: vec![column("name", "Name"), column("status", "Status")],
        rows,
        page: PageInfo {
            next_cursor: None,
            size: 25,
            total: None,
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: Some("user".to_string()),
        list_columns_at: 1,
        item_noun: None,
    })
}

/// Two users, a guild and a row with no entity, in that order around the guild.
pub(in crate::tests) fn mixed_rows() -> Vec<Row> {
    vec![
        table_row(Some(("user", "p-1")), "Anna"),
        table_row(Some(("guild", "g-7")), "Night Owls"),
        table_row(None, "system"),
        table_row(Some(("user", "p-2")), "Bjorn"),
    ]
}

/// `count` distinct user ids, `p-0000` upwards.
pub(in crate::tests) fn user_ids(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("p-{i:04}")).collect()
}

/// A `user` label, `handle`, under a 100 ms deadline.
pub(in crate::tests) fn user_label(min_role: Role) -> ContributionDecl {
    let point = Point::EntityLabel {
        kind: "user".to_string(),
    };
    ContributionDecl {
        deadline_ms: 100,
        ..contribution("handle", point, min_role)
    }
}

/// Module `accounts` declaring the `user` kind, with `label` as its one contribution.
pub(in crate::tests) fn label_owner(label: ContributionDecl) -> Manifest {
    user_owner(module("accounts", vec![label], Vec::new(), false))
}

pub(in crate::tests) fn user_ref(id: &str) -> EntityRef {
    EntityRef {
        kind: "user".to_string(),
        id: id.to_string(),
    }
}

/// A cell linking user `id` that draws `value`.
pub(in crate::tests) fn user_link(id: &str, value: &str) -> Cell {
    Cell {
        link: Some(controlplane::Link::Entity(user_ref(id))),
        ..text(value)
    }
}

/// `mixed_rows` with each entity row's name cell drawing its entity as its raw id.
pub(in crate::tests) fn drawn_rows() -> Vec<Row> {
    mixed_rows()
        .into_iter()
        .map(|mut r| {
            if let Some(e) = &r.entity {
                r.cells[0] = Cell {
                    link: Some(controlplane::Link::Entity(e.clone())),
                    ..text(&e.id)
                };
            }
            r
        })
        .collect()
}

pub(in crate::tests) fn labelled(pairs: &[(&str, &str)]) -> labels::Labels {
    pairs
        .iter()
        .map(|(id, text)| (("user".to_string(), id.to_string()), text.to_string()))
        .collect()
}

/// An entity tab declared with `columns: 2` lays its panels out in a two-column grid; a
/// one-column tab does not.
pub(in crate::tests) fn kpi_tile(series: Vec<f64>, capacity: Option<(f64, f64)>) -> KpiTile {
    KpiTile {
        label: "Online".to_string(),
        value: "12".to_string(),
        unit: None,
        delta: None,
        series,
        spark: Palette::Chart1,
        capacity,
        link: None,
    }
}

pub(in crate::tests) fn user_tab(id: &str, tab: &str) -> ContributionDecl {
    let (kind, tab, tab_label) = ("user".to_string(), tab.to_string(), tab.to_string());
    contribution(
        id,
        Point::EntityTab {
            kind,
            tab,
            tab_label,
            columns: 1,
            params: Vec::new(),
        },
        Role::Viewer,
    )
}

/// `module` declaring the `user` entity kind.
pub(in crate::tests) fn user_owner(module: Manifest) -> Manifest {
    let user = controlplane::EntityKindDecl {
        kind: "user".to_string(),
        label: "User".to_string(),
        icon: String::new(),
    };
    Manifest {
        entity_kinds: vec![user],
        ..module
    }
}

/// A form of no fields switching between `modes`.
pub(in crate::tests) fn moded_spec(modes: Vec<controlplane::FormMode>) -> controlplane::FormSpec {
    controlplane::FormSpec {
        fields: Vec::new(),
        hidden: BTreeMap::new(),
        submit_label: "Apply".to_string(),
        note: None,
        revision: None,
        title: None,
        modes,
        reason: controlplane::ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// A mode running the action of its own id.
pub(in crate::tests) fn form_mode(id: &str, label: &str) -> controlplane::FormMode {
    let (id, label) = (id.to_string(), label.to_string());
    controlplane::FormMode {
        action: id.clone(),
        submit_label: label.clone(),
        id,
        label,
    }
}

/// A form of one optional `note` field and a request id switching between `modes`.
pub(in crate::tests) fn request_id_spec(modes: Vec<controlplane::FormMode>) -> controlplane::FormSpec {
    let field = |key: &str, kind: controlplane::FieldKind| controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind,
        required: false,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    };
    let fields = vec![
        field("note", controlplane::FieldKind::String),
        field("rid", controlplane::FieldKind::RequestId),
    ];
    controlplane::FormSpec {
        fields,
        ..moded_spec(modes)
    }
}

/// The note-and-request-id form asking for a change note of `reason`.
pub(in crate::tests) fn reason_spec(reason: controlplane::ReasonReq) -> controlplane::FormSpec {
    controlplane::FormSpec {
        reason,
        reason_label: Some("Change note".to_string()),
        reason_hint: Some("Why? (recorded in the audit log)".to_string()),
        ..request_id_spec(Vec::new())
    }
}

/// A modal `Then::Form` row action of no fields.
pub(in crate::tests) fn modal_form(id: &str) -> ActionDecl {
    let point = ActionPoint::RowAction("user".to_string());
    ActionDecl {
        then: Then::Form(moded_spec(Vec::new())),
        ..action_decl(id, point, true)
    }
}

/// A `multi` prepared `Then::Confirm` table-row action of no reason.
pub(in crate::tests) fn multi_confirm(id: &str) -> ActionDecl {
    let point = ActionPoint::TableRow("locks".to_string());
    ActionDecl {
        multi: true,
        prepare: true,
        then: Then::Confirm(confirm_spec(None)),
        ..action_decl(id, point, true)
    }
}

/// The modal URL of `ledger/<action>` opened on `items`.
pub(in crate::tests) fn items_url(action: &str, items: &[&str]) -> String {
    let query: Vec<String> = items.iter().map(|i| format!("items={i}")).collect();
    format!("/admin/_action/ledger/{action}?{}", query.join("&"))
}

/// An optional field `key` of `kind` with `default`.
pub(in crate::tests) fn plain_field(
    key: &str,
    kind: controlplane::FieldKind,
    default: Option<&str>,
) -> controlplane::Field {
    controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind,
        required: false,
        help: None,
        default: default.map(str::to_string),
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

/// A modal `Then::Form` row action of `fields`.
pub(in crate::tests) fn modal_form_of(id: &str, fields: Vec<controlplane::Field>) -> ActionDecl {
    let spec = controlplane::FormSpec {
        fields,
        ..moded_spec(Vec::new())
    };
    let point = ActionPoint::RowAction("user".to_string());
    ActionDecl {
        then: Then::Form(spec),
        ..action_decl(id, point, true)
    }
}

/// A confirm of no reason, asking for `type_to_confirm` when given.
pub(in crate::tests) fn confirm_spec(type_to_confirm: Option<&str>) -> controlplane::ConfirmSpec {
    controlplane::ConfirmSpec {
        title: "Skip".to_string(),
        body: "Skip the event.".to_string(),
        tone: controlplane::ConfirmTone::Danger,
        impact: Vec::new(),
        reason: controlplane::ReasonReq::None,
        reason_hint: None,
        type_to_confirm: type_to_confirm.map(str::to_string),
        confirm_label: "Skip".to_string(),
    }
}
