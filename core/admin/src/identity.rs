//! The operator identity's username and role vocabulary: the ONE normalization
//! authority for `admin.users.username` and the `controlplane::Role` <-> string twins
//! shared by the login path, the portal and `tools/adminctl`.

use crate::password::{username_within_cap, MAX_USERNAME_BYTES};

/// The ONE authority for turning raw username input into the value that gets
/// bound to `admin.users.username` — trims, then cap-checks the TRIMMED value
/// against [`MAX_USERNAME_BYTES`] via [`username_within_cap`]. Shared by the login
/// handler (`login_submit`, below) and every `tools/adminctl` mutation that binds a
/// username (`create_user`, `delete_user`), so a CLI-created account can never store
/// a username the login path would then reject as empty/over-cap — the zombie
/// account defect this fn closes. `pub` (not `pub(crate)`): `adminctl` is a
/// different crate and is the ONLY enforcement point for `install.sh`/`install.ps1`,
/// which pass argv straight through.
pub fn normalize_username(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("username must not be empty".to_string());
    }
    if !username_within_cap(trimmed) {
        return Err(format!("username exceeds the {MAX_USERNAME_BYTES}-byte cap"));
    }
    Ok(trimmed.to_string())
}

pub fn parse_role(input: &str) -> Result<controlplane::Role, String> {
    match input {
        "admin" => Ok(controlplane::Role::Admin),
        "operator" => Ok(controlplane::Role::Operator),
        "viewer" => Ok(controlplane::Role::Viewer),
        other => Err(format!("unknown role {other:?} (expected admin, operator or viewer)")),
    }
}

pub fn role_name(role: controlplane::Role) -> &'static str {
    crate::render::seen::record(&role);
    match role {
        controlplane::Role::Admin => "admin",
        controlplane::Role::Operator => "operator",
        controlplane::Role::Viewer => "viewer",
    }
}
