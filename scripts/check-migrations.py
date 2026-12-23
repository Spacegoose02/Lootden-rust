#!/usr/bin/env python3
"""Checks that crates/lootden-server/migrations matches the TS server's MIGRATIONS array.

The Rust and TS servers share one database file, so they must run the same migrations in
the same order. Usage: check-migrations.py <path to the TS app's packages/server/src/db/database.ts>
Lines are compared with their leading and trailing spaces dropped and blank lines skipped,
because the TS copies sit indented inside template strings.
"""

import re
import sys
from pathlib import Path

MIGRATIONS_DIR = Path(__file__).resolve().parent.parent / "crates" / "lootden-server" / "migrations"


def normalize(sql: str) -> list[str]:
    return [line.strip() for line in sql.splitlines() if line.strip()]


def ts_migrations(source: str) -> list[str]:
    start = source.index("export const MIGRATIONS: string[] = [")
    end = source.index("\n];", start)
    return re.findall(r"`([^`]*)`", source[start:end])


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    ts = ts_migrations(Path(sys.argv[1]).read_text(encoding="utf-8"))
    rust = sorted(MIGRATIONS_DIR.glob("*.sql"))
    problems = []
    if len(ts) != len(rust):
        problems.append(f"TS has {len(ts)} migrations, Rust has {len(rust)}")
    for i, (t, r) in enumerate(zip(ts, rust), start=1):
        if normalize(t) != normalize(r.read_text(encoding="utf-8")):
            problems.append(f"migration {i} ({r.name}) differs from the TS one")
    for p in problems:
        print(p, file=sys.stderr)
    if problems:
        print("Copy the missing or changed migrations from the TS app (see CLAUDE.md, The compatibility rule).", file=sys.stderr)
        return 1
    print(f"{len(rust)} migrations match the TS server")
    return 0


if __name__ == "__main__":
    sys.exit(main())
