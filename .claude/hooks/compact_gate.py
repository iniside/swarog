#!/usr/bin/env python
"""PreCompact: adds to the summary instructions what must survive. Never blocks."""
import sys

SUMMARY_INSTRUCTIONS = (
    "Keep, verbatim where short: the owner's decisions and rulings with their dates; the active plan "
    "file and the current and next step ids; the merge request ids and commit shas of this session; every "
    "file path that matters for the work left; every open punch list or leftover; the ids and tasks of "
    "subagents still running; any rule the owner restated in this conversation."
)

if __name__ == "__main__":
    print(SUMMARY_INSTRUCTIONS)
    sys.exit(0)
