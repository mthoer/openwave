#!/usr/bin/env python3
"""Normalize and merge an lcov report from cargo-llvm-cov.

Some integration tests compile a private copy of a source file with
include!("../src/x.rs"). Their coverage is recorded under
crates/<crate>/tests/../src/x.rs and never meets src/x.rs. This merges every
record by its normalized path, keeps only product sources under the current
directory (the checkout), and prints a per-file line summary.

Code that only runs against physical hardware or the host session can be
left out between `LCOV_EXCL_START: <reason>` and `LCOV_EXCL_STOP` comments,
or with `LCOV_EXCL_LINE: <reason>` on one line. A marker without a reason
is an error, and every exclusion is listed after the summary. Inline
`#[cfg(test)]` modules are test code, like the tests/ directories.

usage: coverage-merge.py <in.info> <out.info> [--ignore REGEX]
"""
import os
import re
import sys
from collections import defaultdict


def parse(path):
    lines = defaultdict(dict)
    current = None
    with open(path, encoding="utf-8") as report:
        for raw in report:
            line = raw.strip()
            if line.startswith("SF:"):
                current = os.path.normpath(line[3:])
            elif line.startswith("DA:") and current:
                number, hits = line[3:].split(",")[:2]
                record = lines[current]
                record[int(number)] = record.get(int(number), 0) + int(hits)
            elif line == "end_of_record":
                current = None
    return lines


MARKER = re.compile(r"LCOV_EXCL_(START|STOP|LINE)\b:?\s*(.*)")


def test_modules(lines):
    """Line numbers of inline `#[cfg(test)] mod name { ... }` modules."""
    excluded = set()
    number = 0
    while number < len(lines):
        if lines[number].strip() == "#[cfg(test)]" and number + 1 < len(lines) and re.match(
            r"\s*(pub(\(crate\))?\s+)?mod\s+\w+\s*\{\s*$", lines[number + 1]
        ):
            depth, end = 0, len(lines)
            for index in range(number + 1, len(lines)):
                depth += lines[index].count("{") - lines[index].count("}")
                if depth == 0:
                    end = index + 1
                    break
            excluded.update(range(number + 1, end + 1))
            number = end
        number += 1
    return excluded


def exclusions(path):
    """Line numbers left out of the report, with the reason for each range."""
    with open(path, encoding="utf-8") as source:
        lines = source.readlines()
    excluded, ranges = test_modules(lines), []
    start = reason = None
    for number, text in enumerate(lines, 1):
        found = MARKER.search(text)
        if not found:
            if start is not None:
                excluded.add(number)
            continue
        kind, why = found.group(1), found.group(2).strip()
        if kind == "STOP":
            if start is None:
                sys.exit(f"{path}:{number}: LCOV_EXCL_STOP without START")
            ranges.append((start, number, reason))
            start = None
            continue
        if not why:
            sys.exit(f"{path}:{number}: LCOV_EXCL_{kind} needs a reason")
        if kind == "LINE":
            excluded.add(number)
            ranges.append((number, number, why))
        elif start is not None:
            sys.exit(f"{path}:{number}: nested LCOV_EXCL_START")
        else:
            start, reason = number, why
    if start is not None:
        sys.exit(f"{path}:{start}: LCOV_EXCL_START without STOP")
    return excluded, ranges


def product(path, ignore):
    # Dependencies and the toolchain live outside the checkout.
    if not path.startswith(os.getcwd() + os.sep):
        return False
    parts = path.split(os.sep)
    if "tests" in parts or "examples" in parts:
        return False
    return not (ignore and re.search(ignore, path))


def main(argv):
    if len(argv) < 3:
        sys.exit(__doc__)
    source, target = argv[1], argv[2]
    ignore = argv[argv.index("--ignore") + 1] if "--ignore" in argv else None
    files = {p: d for p, d in parse(source).items() if product(p, ignore)}
    root = os.path.commonpath(list(files)) if files else ""
    excluded_ranges = []
    for path, data in files.items():
        excluded, ranges = exclusions(path)
        for number in excluded:
            data.pop(number, None)
        excluded_ranges += [(os.path.relpath(path, root), *r) for r in ranges]
    total_lines = total_hit = 0
    rows = []
    with open(target, "w", encoding="utf-8") as out:
        for path in sorted(files):
            data = files[path]
            if not data:
                continue
            hit = sum(1 for count in data.values() if count > 0)
            out.write(f"SF:{path}\n")
            for number in sorted(data):
                out.write(f"DA:{number},{data[number]}\n")
            out.write(f"LF:{len(data)}\nLH:{hit}\nend_of_record\n")
            total_lines += len(data)
            total_hit += hit
            rows.append((os.path.relpath(path, root), len(data), hit))
    width = max((len(name) for name, _, _ in rows), default=8)
    print(f"{'Filename':<{width}}  {'Lines':>6}  {'Missed':>6}  {'Cover':>7}")
    for name, count, hit in rows:
        print(f"{name:<{width}}  {count:>6}  {count - hit:>6}  {100 * hit / count:>6.2f}%")
    percent = 100 * total_hit / total_lines if total_lines else 100.0
    print(f"{'TOTAL':<{width}}  {total_lines:>6}  {total_lines - total_hit:>6}  {percent:>6.2f}%")
    if excluded_ranges:
        print("\nExcluded from coverage:")
        for name, first, last, why in sorted(excluded_ranges):
            print(f"  {name}:{first}-{last}  {why}")


if __name__ == "__main__":
    main(sys.argv)
