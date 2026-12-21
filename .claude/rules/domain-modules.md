---
paths:
  - "modules/**"
  - "api/**"
  - "cmd/**"
  - "demos/**"
  - "core/admin/**"
---

# Domain modules

Contracts, seam choices and gotchas of each module: `.claude/rules/modules/<module>.md`,
loaded by path. Read another module's file when you consume its contract. Per-module
mechanics live in `modules/<name>/src/lib.rs` headers and the `api/<name>/` traits.
