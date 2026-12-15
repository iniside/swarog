# Lore import

Last updated: 2026-12-15

## In progress

_None._

## Open

### Known limits (tracker-f1-16-swarog-in-lore step 2)

- [ ] **Exec bit lost on a Windows copy**
  Lore stages the mode from the file's metadata and NTFS has none, so the first copy stored every file
  non-executable. At planning time git history had 38 executable entries, 7 at HEAD (six shell scripts under `scripts/`
  and `.claude/hooks/git-commit-msg.sh`). A clone on Linux needs `chmod +x`. The exec-bit-only git commit `1fc26974` is
  skipped for the same reason. See [lore-import](../reference/lore-import.md).
- [ ] **The Step 2 rehearsal was not run as written**
  No throwaway Lore repository and no real-output fixtures under `tools/lore-import/tests/fixtures/`; the `lore`
  adapter's parsers (`history`, `stage`, `status` JSON, the `NothingStaged` text) are proven only by the live copy of
  2026-12-15 (4257 revisions, `nothing to copy` on re-run), not by fixture tests. Also unrecorded: the first push of an
  empty clone (the live repository was not empty-cloned by the tool) and the `--case rename` handling on a real
  case-only rename.

## Notes

- Decision 4 of the plan (new commits by hand or by re-running the tool): new commits go to Lore by hand as ordinary
  commits without the import trailer, Lore first in agent steps (owner 2026-12-15); the rule is in
  `.agents/shared/core-rules.md` **Lore commits**.
