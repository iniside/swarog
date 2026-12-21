# Reviewing a Lore merge request

Profile `reviewer`. Below, `lore -- <args>` means
`tracker --profile reviewer lore -- --repository <slot> <args>`.

1. `tracker --profile reviewer review start <id> --agent core-reviewer --model <your model>`
   saves the head you review; `mr show <id>` prints it with the branches.
2. **Read in the slot**, never under `G:/Projects/swarog` (that is `main`). `lore -- status --scan`
   must show the source branch at that head with no modified files, else report "not tested".
   `lore -- branch diff main --source <source>` lists the paths; `--file-diff` adds the patch.
   Do not edit or push.
3. **Test in the slot:** `cd <slot> && cargo run -p verifyctl -- test -- <cargo test args>`.
4. **Record.** One `mr comment <id> [--file <f> [--line <l>]] "<body>"` per finding, saying
   whether it blocks and its origin. Then `review pass <id>` or `review reject <id>
   --body-file <f>`. Exit 122: the head moved, run `review start` again and read the new head.
5. **Report** the request id, the head, the tests run, and the verdict with its punch list.

After a fix round check only the punch list at the new head, and `mr resolve` your threads.
