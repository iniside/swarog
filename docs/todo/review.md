# Review TODO

Last updated: 2026-12-02

## In progress

_None._

## Open

### Known limits (review-module step 10d2)

- [ ] **Walk-in reviewers are not capped**
  `MAX_REVIEWERS` (16) bounds only the list the author names in `create` and `set_reviewers`. A player with
  `read` who sends `review` is added as a reviewer without a cap, so `get` can return more than 16 reviewers,
  unpaged. Their number is bounded by the repository's readers. Owner decision (2026-12-02): no Conflict on
  `review`; page the reviewer list in `get` if it ever matters.
