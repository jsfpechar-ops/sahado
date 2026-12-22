#!/usr/bin/env python3
"""Apply the FIND/REPLACE blocks of ONE brief exactly as written.

    python3 docs/briefs/08-audit-fixes/apply_brief.py F01            # check only
    python3 docs/briefs/08-audit-fixes/apply_brief.py F01 --apply    # change files

Run from the repository root. Nothing is written unless EVERY block matches
exactly once, so a failed run leaves the repository untouched.
"""
import pathlib
import re
import sys

FENCE = "`````"
BLOCK = re.compile(
    r"^#### Edit \d+ — `(?P<path>[^`]+)`\n\n"
    r"(?:FIND:\n\n" + FENCE + r"text\n(?P<find>.*?)\n" + FENCE + r"\n\nREPLACE WITH:|(?P<new>NEW FILE:))\n\n"
    + FENCE + r"text\n(?P<repl>.*?)\n" + FENCE + r"$",
    re.S | re.M,
)


def main() -> int:
    args = [a for a in sys.argv[1:] if a != "--apply"]
    if len(args) != 1:
        print(__doc__)
        return 2
    here = pathlib.Path(__file__).resolve().parent
    briefs = sorted(here.glob(f"*{args[0]}*.md"))
    if len(briefs) != 1:
        print(f"STOP: expected exactly one brief for {args[0]}, found {len(briefs)}")
        return 1
    text = briefs[0].read_text(encoding="utf-8")
    blocks = list(BLOCK.finditer(text))
    declared = text.count("\n#### Edit ")
    if not blocks or len(blocks) != declared:
        print(f"STOP: brief declares {declared} edits but {len(blocks)} could be read")
        return 1

    files: dict[str, str] = {}
    for i, m in enumerate(blocks, 1):
        path = pathlib.Path(m["path"])
        if m["new"]:
            if path.exists():
                print(f"STOP: edit {i}: {path} already exists")
                return 1
            files[m["path"]] = m["repl"] + "\n"
            continue
        if m["path"] not in files:
            if not path.exists():
                print(f"STOP: edit {i}: {path} does not exist")
                return 1
            files[m["path"]] = path.read_bytes().decode("utf-8").replace("\r\n", "\n")
        count = files[m["path"]].count(m["find"])
        if count != 1:
            print(f"STOP: edit {i}: FIND text occurs {count} times in {path} (must be 1)")
            print("      Is the previous brief applied? Is this brief already applied?")
            return 1
        files[m["path"]] = files[m["path"]].replace(m["find"], m["repl"])

    if "--apply" not in sys.argv:
        print(f"OK: all {len(blocks)} edits match. Run again with --apply to change the files.")
        return 0
    for name, content in files.items():
        p = pathlib.Path(name)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(content.encode("utf-8"))
        print(f"changed {name}")
    print(f"DONE: {len(blocks)} edits applied. Now run the checks in {briefs[0].name}.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
