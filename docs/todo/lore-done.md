# Lore (done)

Last updated: 2026-12-01

- [x] **Live monolith run of Swarog as loreserver's identity provider** (2026-12-01, lore-live-monolith step 4)
  Writer `iniside#6800`: login, `repository create lore://<host>/swarog-test`, stage/commit/push of revision 1,
  `repository list` shows it. Reader `reader#2038` with only a reader grant on the repository: clone succeeded,
  push failed with `[Error] Not authorized to access repository` from loreserver.

- [x] **An unregister retried after a lost answer gets Forbidden** (2026-12-01, lore-user-service step 6b)
  The retry finds no row and no holder on the dropped resource, so the id is unknown and the
  unregister answers Ok.
