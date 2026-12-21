---
paths:
  - "modules/authz/**"
  - "api/authz/**"
  - "cmd/authz-svc/**"
---

# authz

- **authz** — wire-only: `AuthzCatalog` (a module declares a kind and its actions, and
  adds the roles a kind lacks, leaving an existing role as stored; a declared role an operator
  deletes returns at the next declaration), `AuthzWrite`
  (grant/revoke, a checked grant and revoke that write only while the principal's role on the
  resource is the one the caller saw, the same checked grant and revoke of a principal's global role
  on a kind, creator grant/drop resource; the checked ops refuse strictly, a held role equal to the
  one asked for or an already absent grant included, and are not `#[retry_safe]`, so a lost answer
  is Unavailable; given `keep`, the checked grant and revoke on a resource refuse with `LAST_HOLDER` a write that
  would leave no user holding that action there where one did, counted under the resource's lock) and `AuthzQuery` (actions, resources, holders, a kind's roles, a principal's grants
  on a kind, a principal's global role on a kind) over `authz-svc`'s internal edge; editing or
  deleting a role, and an unchecked set or clear of a global role, are `Service` methods, not on the
  wire. A principal is a user or a service client (a client
  write is checked through `accountsapi::ClientDirectory`). A deleted user's grants and global roles are
  purged on the `user-purge` schedule, a deleted client's (`client.deleted`) on the same fire
  (`modules/authz/src/lib.rs` header). Operators use the
  `Access control` page (`modules/authz/src/admin.rs`, a `controlplane::Provider` served
  over `cp.*` in both topologies): a kinds table and, per kind, Roles, Global, Grants and
  Effective tabs. Viewers read; Operators create, edit and delete roles, set the creator
  role, and set, change or clear global roles and grants. Role and creator-role edits are
  compare-and-set on the revision the form showed, and the Effective tab answers what a
  user may do on a kind or resource.
