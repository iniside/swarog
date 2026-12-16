# GameBackend

`AGENTS.md` (imported below) is the entry point: it routes each action to the
`.agents/` files that hold the rules. Claude Code runtime mechanics live in
`.agents/adapters/claude.md`.

@AGENTS.md

## Memory

Do not create new memory entries (files in the auto-memory directory or lines in
`MEMORY.md`). Existing entries may be updated or deleted when the owner asks.
