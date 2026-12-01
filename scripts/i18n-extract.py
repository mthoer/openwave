#!/usr/bin/env python3
"""Keep the interface translations in step with the code.

Finds every tr("..."), trf("...", ...) and n_("...") message in the crates,
outside its #[cfg(test)] modules, and writes them to po/openwave.pot in the
order they first appear. Each po/<language>.po keeps its translations, gains
new messages untranslated and drops messages the code no longer uses.

usage: i18n-extract.py --update   rewrite po/openwave.pot and po/*.po
       i18n-extract.py --check    fail if either is stale, or a translation is missing or
                                  does not keep the message's {placeholders}
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SOURCES = [ROOT / "crates" / name / "src" for name in ("openwave-core", "openwave-runtime", "openwave-desktop")]
PO = ROOT / "po"
CALL = re.compile(r'\b(?:trf?|n_)\(\s*"((?:[^"\\]|\\.)*)"')
TEST_MODULE = re.compile(r"^#\[cfg\(test\)\]\s*\n\s*mod \w+ \{", re.MULTILINE)
HEADER = '''msgid ""
msgstr ""
"Project-Id-Version: OpenWave\\n"
"MIME-Version: 1.0\\n"
"Content-Type: text/plain; charset=UTF-8\\n"
"Content-Transfer-Encoding: 8bit\\n"
'''


def rust_unescape(text):
    return re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t"}.get(m.group(1), m.group(1)), text)


def po_quote(text):
    escaped = text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\t", "\\t")
    return f'"{escaped}"'


def po_unquote(line):
    body = line.strip()[1:-1]
    return re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t"}.get(m.group(1), m.group(1)), body)


def messages():
    """Message -> files that use it, in order of first appearance."""
    found = {}
    for path in sorted(p for source in SOURCES for p in source.rglob("*.rs")):
        text = path.read_text(encoding="utf-8")
        test = TEST_MODULE.search(text)
        if test:
            text = text[: test.start()]
        # Comment lines mention tr("...") in prose; they are not messages.
        text = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("//"))
        for match in CALL.finditer(text):
            message = rust_unescape(match.group(1))
            files = found.setdefault(message, [])
            name = str(path.relative_to(ROOT))
            if name not in files:
                files.append(name)
    return found


def template(found):
    parts = [HEADER]
    for message, files in found.items():
        parts.append("".join(f"#: {name}\n" for name in files) + f"msgid {po_quote(message)}\nmsgstr \"\"\n")
    return "\n".join(parts)


def translations(path):
    """msgid -> msgstr of an existing catalog, header excluded."""
    entries, field, current = {}, None, {"msgid": None, "msgstr": None}

    def flush():
        if current["msgid"]:
            entries[current["msgid"]] = current["msgstr"] or ""
        current.update(msgid=None, msgstr=None)

    for line in path.read_text(encoding="utf-8").splitlines() + [""]:
        stripped = line.strip()
        if not stripped:
            flush()
            field = None
        elif stripped.startswith("#"):
            continue
        elif stripped.startswith("msgid "):
            flush()
            field, current["msgid"] = "msgid", po_unquote(stripped[6:])
        elif stripped.startswith("msgstr "):
            field, current["msgstr"] = "msgstr", po_unquote(stripped[7:])
        elif stripped.startswith('"') and field:
            current[field] += po_unquote(stripped)
    return entries


def catalog(found, known, language):
    header = HEADER + f'"Language: {language}\\n"\n"Plural-Forms: nplurals=2; plural=(n != 1);\\n"\n'
    parts = [header]
    for message, files in found.items():
        parts.append(
            "".join(f"#: {name}\n" for name in files)
            + f"msgid {po_quote(message)}\nmsgstr {po_quote(known.get(message, ''))}\n"
        )
    return "\n".join(parts)


def main(argv):
    if len(argv) != 2 or argv[1] not in ("--update", "--check"):
        sys.exit(__doc__)
    found = messages()
    expected = {PO / "openwave.pot": template(found)}
    missing = []
    for path in sorted(PO.glob("*.po")):
        known = translations(path)
        expected[path] = catalog(found, known, path.stem)
        missing += [f"{path.name}: {m!r}" for m in found if not known.get(m)]
        placeholder = re.compile(r"\{\w+\}")
        missing += [
            f"{path.name}: placeholders differ in {m!r}"
            for m in found
            if known.get(m) and sorted(placeholder.findall(m)) != sorted(placeholder.findall(known[m]))
        ]
    if argv[1] == "--update":
        PO.mkdir(exist_ok=True)
        for path, text in expected.items():
            path.write_text(text, encoding="utf-8")
        print(f"{len(found)} messages; {len(missing)} untranslated")
        return
    stale = [p.name for p, text in expected.items() if not p.exists() or p.read_text(encoding="utf-8") != text]
    for name in stale:
        print(f"stale: {name} (run scripts/i18n-extract.py --update)")
    for entry in missing:
        print(f"translation problem: {entry}")
    if stale or missing:
        sys.exit(1)
    print(f"{len(found)} messages, all translated")


if __name__ == "__main__":
    main(sys.argv)
