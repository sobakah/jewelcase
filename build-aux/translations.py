#!/usr/bin/env python3
"""Keeps the translations in po/ in step with the source.

translations.py          updates po/*.po: new texts come in untranslated, changed
                         ones marked "fuzzy", ones no longer used go
translations.py --check  fails if a text in the source isn't in a catalogue, isn't
                         translated, or lost a placeholder or keyboard mnemonic

Used instead of Meson's jewelcase-pot and jewelcase-update-po: xgettext (1.0)
doesn't see texts inside Rust macros (glib::clone!, vec!), about one in ten
here, and would drop their translations. So the Rust files are read here,
xgettext reads the others.
"""

import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PO = ROOT / "po"
DOMAIN = "jewelcase"

# A string literal as Rust writes it, without the quotes.
LITERAL = r'"((?:[^"\\]|\\.)*)"'
# Each call with how many strings it takes: context, text, plural.
CALLS = {
    "gettext": ("id",),
    "ngettext": ("id", "plural"),
    "pgettext": ("context", "id"),
    "npgettext": ("context", "id", "plural"),
}
CALL = re.compile(r"(?<![\w.])(?:gettextrs::)?(" + "|".join(CALLS) + r")\(")
PLACEHOLDER = re.compile(r"\{\w*\}")


def run(*args, **kwargs):
    return subprocess.run(args, check=True, cwd=ROOT, text=True, **kwargs)


def listed(name):
    lines = (PO / name).read_text().splitlines()
    return [l.strip() for l in lines if l.strip() and not l.startswith("#")]


def rust_to_po(text):
    """The same string in a PO file: a line continued with \\ goes on at its
    first letter, as Rust reads it."""
    text = re.sub(r"\\\n\s*", "", text)
    text = re.sub(r"\\u\{([0-9a-fA-F]+)\}", lambda m: chr(int(m[1], 16)), text)
    return text.replace("\\'", "'").replace("\n", "\\n")


def rust_texts(path):
    """The translatable texts of a Rust file: (line, comment, call's strings)."""
    source = (ROOT / path).read_text()
    lines = source.splitlines()
    for call in CALL.finditer(source):
        line = source.count("\n", 0, call.start())
        if lines[line].lstrip().startswith("//"):
            continue
        strings, at = {}, call.end()
        for kind in CALLS[call[1]]:
            literal = re.compile(r"\s*" + LITERAL + r"\s*,?", re.S).match(source, at)
            if not literal:
                sys.exit(f"{path}:{line + 1}: {call[1]}() needs a string literal")
            strings[kind] = rust_to_po(literal[1])
            at = literal.end()
        yield line + 1, translators_comment(lines, line), strings


def translators_comment(lines, line):
    """The "Translators:" comment above a call, up to four lines of its
    statement in between."""
    above = line - 1
    while above >= max(0, line - 4) and not lines[above].lstrip().startswith("//"):
        if lines[above].rstrip().endswith((";", "}", "},")) or CALL.search(lines[above]):
            return []
        above -= 1
    comment = []
    while above >= 0 and lines[above].lstrip().startswith("//"):
        comment.insert(0, lines[above].lstrip().lstrip("/").strip())
        above -= 1
    start = next((i for i, l in enumerate(comment) if l.startswith("Translators:")), None)
    return [] if start is None else comment[start:]


def template(folder):
    """Writes the template with every text in the source; returns its path."""
    files = listed("POTFILES.in")
    rust = [f for f in files if f.endswith(".rs")]
    texts = {}
    for path in rust:
        for line, comment, strings in rust_texts(path):
            text = texts.setdefault(
                (strings.get("context"), strings["id"]), {"comments": [], "places": []}
            )
            text["places"].append(f"{path}:{line}")
            if text.setdefault("plural", strings.get("plural")) != strings.get("plural"):
                sys.exit(
                    f"{path}:{line}: “{strings['id']}” is used with and without this plural:"
                    " give one of them a context (npgettext)"
                )
            text["comments"] += [c for c in comment if c not in text["comments"]]
    written = [
        'msgid ""\nmsgstr ""\n"Content-Type: text/plain; charset=UTF-8\\n"\n'
        '"Plural-Forms: nplurals=INTEGER; plural=EXPRESSION;\\n"\n'
    ]
    for (context, original), text in texts.items():
        entry = [f"#. {c}" for c in text["comments"]]
        entry.append("#: " + " ".join(text["places"]))
        if context:
            entry.append(f'msgctxt "{context}"')
        entry.append(f'msgid "{original}"')
        if text["plural"]:
            entry.append(f'msgid_plural "{text["plural"]}"')
            entry += ['msgstr[0] ""', 'msgstr[1] ""']
        else:
            entry.append('msgstr ""')
        written.append("\n".join(entry) + "\n")
    from_rust, from_others = folder / "rust.pot", folder / "others.pot"
    from_rust.write_text("\n".join(written))

    def xgettext(files, *args):
        # With its header: without one, it drops every letter outside ASCII.
        run("xgettext", "--from-code=UTF-8", "--add-comments=Translators", *args,
            "-o", from_others, *files, stderr=subprocess.DEVNULL)

    others = [f for f in files if not f.endswith(".rs")]
    blueprints = [f for f in others if f.endswith(".blp")]
    # Blueprint's _() and C_() read like C's.
    xgettext(blueprints, "--language=C", "--keyword=_", "--keyword=C_:1c,2")
    xgettext([f for f in others if f not in blueprints], "--join-existing")
    pot = folder / f"{DOMAIN}.pot"
    # --use-first: the header written above, without a date that always changes.
    run("msgcat", "--use-first", "--sort-by-file", "-o", pot, from_rust, from_others)
    return pot


def entries(path):
    """The catalogue's entries: {(context, id): {"plural", "str", "fuzzy"}}."""
    plain = run("msgcat", "--no-wrap", path, stdout=subprocess.PIPE).stdout
    found = {}
    for block in plain.split("\n\n"):
        fields = dict(re.findall(r'^(msg\w+(?:\[\d\])?) ((?:".*"\n?)+)', block, re.M))
        fields = {k: "".join(re.findall(r'"(.*)"', v)) for k, v in fields.items()}
        if not fields.get("msgid"):
            continue
        found[fields.get("msgctxt"), fields["msgid"]] = {
            "plural": fields.get("msgid_plural"),
            "str": [v for k, v in fields.items() if k.startswith("msgstr")],
            "fuzzy": re.search(r"^#,.*\bfuzzy\b", block, re.M) is not None,
        }
    return found


def wrong(text, entry):
    """What's wrong with an entry's translation, or None."""
    context, original = text
    if entry["fuzzy"]:
        return "is out of date (fuzzy)"
    if not all(entry["str"]):
        return "isn't translated"
    sources = [original, entry["plural"] or original]
    for i, translation in enumerate(entry["str"]):
        want = sorted(PLACEHOLDER.findall(sources[min(i, 1)]))
        if sorted(PLACEHOLDER.findall(translation)) != want:
            return f"needs the placeholders {want}"
        if original.count("_") != translation.count("_"):
            return "needs a mnemonic (_) exactly where the original has one"
        for end in (str.startswith, str.endswith):
            if end(original, " ") != end(translation, " "):
                return "needs the original's spaces at its ends"
    return None


def unlisted():
    """Source files with translatable texts that POTFILES.in doesn't name."""
    names = set(listed("POTFILES.in"))
    for path in sorted((ROOT / "app/src").rglob("*.rs")):
        name = str(path.relative_to(ROOT))
        if name not in names and any(True for _ in rust_texts(name)):
            yield name
    for path in sorted((ROOT / "data/resources/ui").glob("*.blp")):
        name = str(path.relative_to(ROOT))
        if name not in names:
            yield name


def check(pot):
    problems = [f"po/POTFILES.in doesn't list {name}" for name in unlisted()]
    wanted = entries(pot)
    for language in listed("LINGUAS"):
        po = PO / f"{language}.po"
        run("msgfmt", "--check", "-o", "/dev/null", po)
        translated = entries(po)
        for text, entry in wanted.items():
            there = translated.get(text)
            if there is None or there["plural"] != entry["plural"]:
                problem = "isn't in the catalogue"
            else:
                problem = wrong(text, there)
            if problem:
                problems.append(f"{po.name}: “{text[1]}” {problem}")
    for problem in problems:
        print(problem)
    if problems:
        sys.exit("Run build-aux/translations.py and translate what's missing in po/.")


def update(pot):
    for name in unlisted():
        print(f"po/POTFILES.in doesn't list {name}")
    for language in listed("LINGUAS"):
        po = PO / f"{language}.po"
        if not po.exists():
            run("msginit", "--no-translator", f"--locale={language}", "-i", pot, "-o", po)
        run("msgmerge", "--update", "--backup=none", "--sort-by-file", "--previous", po, pot)
        run("msgattrib", "--no-obsolete", "-o", po, po)
        run("msgfmt", "--statistics", "-o", "/dev/null", po)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        template_path = template(Path(folder))
        (check if sys.argv[1:] == ["--check"] else update)(template_path)
