#!/usr/bin/env python3
"""Collects every text of Obsidra for the translators, and brings their work back.

    scripts/texts.py          writes po/obsidra.pot, brings every po/*.po up to date and says what is missing,
                              lists the finished languages in resources.gresource.xml,
                              and puts the translations into the files of the desktop in data/
    scripts/texts.py --check  writes nothing; fails when one of these files is not up to date

Needs nothing but Python. The texts are what stands in t!, tn!, tc! and mark! in the source."""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PO = ROOT / "crates/obsidra/po"
LIST = ROOT / "crates/obsidra/resources.gresource.xml"
DATA = ROOT / "data"
SHIPPED = 0.9  # a language with less of the texts than this is not offered yet

STRING = r'"((?:[^"\\]|\\.)*)"'
CALL = re.compile(rf"\b(t|tn|tc|mark)!\(\s*{STRING}(?:\s*,\s*{STRING})?", re.S)
# Comments and test code hold examples, not texts.
SKIPPED = re.compile(r"^\s*//[^\n]*$", re.M)
TESTS = re.compile(r"^#\[cfg\(test\)\]\nmod \w+ \{", re.M)
DESKTOP = re.compile(r"^(Name|GenericName|Comment|Keywords)=(.*)$", re.M)
XML = re.compile(r"^( *)<(summary|p|li|description|message)>([^<]+)</\2>$", re.M)
NAME = re.compile(r"\{\w+\}")


class Text:
    """One entry: what is asked for, where it is used, and what the translators wrote."""

    def __init__(self, key, many=None, context=None):
        self.key, self.many, self.context = key, many, context
        self.files, self.notes, self.doubt, self.done = set(), [], False, []

    def id(self):
        return self.context, self.key

    def finished(self):
        return bool(self.done) and all(self.done) and not self.doubt

    def write(self, forms):
        lines = list(self.notes)
        lines += [f"#: {f}" for f in sorted(self.files)]
        if self.doubt:
            lines.append("#, fuzzy")
        if self.context:
            lines.append(f"msgctxt {quote(self.context)}")
        lines.append(f"msgid {quote(self.key)}")
        done = self.done or [""]
        if self.many is None:
            lines.append(f"msgstr {quote(done[0])}")
        else:
            lines.append(f"msgid_plural {quote(self.many)}")
            lines += [f"msgstr[{i}] {quote(done[i] if i < len(done) else '')}" for i in range(forms)]
        return "\n".join(lines) + "\n"


def quote(text):
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\t", "\\t") + '"'


def plain(text):
    """What a Rust string says."""
    text = re.sub(r"\\\n\s*", "", text)
    signs = {"n": "\n", "t": "\t", "r": "\r", "0": "\0"}
    return re.sub(r"\\(?:u\{([0-9a-fA-F]+)\}|(.))", lambda m: chr(int(m[1], 16)) if m[1] else signs.get(m[2], m[2]), text)


def collect():
    found = {}

    def add(text, file):
        old = found.setdefault(text.id(), text)
        old.many = old.many or text.many
        old.files.add(str(file.relative_to(ROOT)))

    for file in sorted(ROOT.glob("crates/*/src/**/*.rs")):
        # The first lines of this module explain the macros.
        source = file.read_text()
        test = TESTS.search(source)
        source = SKIPPED.sub("", source[: test.start()] if test else source)
        for kind, first, second in CALL.findall(source):
            first, second = plain(first), plain(second)
            if kind == "tc":
                add(Text(second, context=first), file)
            else:
                add(Text(first, second if kind == "tn" else None), file)
    for file in sorted(DATA.glob("**/*.desktop")):
        for _, text in DESKTOP.findall(file.read_text()):
            if text != "Obsidra":
                add(Text(text), file)
    for file in [*DATA.glob("*.metainfo.xml"), *DATA.glob("*.policy")]:
        for _, _, text in XML.findall(file.read_text()):
            add(Text(text), file)
    return found


def read(file):
    """The first entry, with the facts about the language, and the texts."""
    head, *entries = file.read_text().strip().split("\n\n")
    texts = {}
    for entry in entries:
        text, at = Text(""), None
        parts = {"msgctxt": "", "msgid": "", "msgid_plural": ""}
        done = []
        for line in entry.splitlines():
            if line.startswith("#"):
                if line.startswith("#,"):
                    text.doubt = "fuzzy" in line
                elif not line.startswith("#:"):
                    text.notes.append(line)
                continue
            word, _, rest = line.partition(" ") if line[0] != '"' else (None, "", line)
            if word:
                at = word
                if word.startswith("msgstr"):
                    done.append("")
            value = plain(rest.strip()[1:-1])
            if at.startswith("msgstr"):
                done[-1] += value
            else:
                parts[at] += value
        text.key, text.context, text.many = parts["msgid"], parts["msgctxt"] or None, parts["msgid_plural"] or None
        text.done = done if any(done) else []
        if text.key:
            texts[text.id()] = text
    return head, texts


def merge(file, wanted):
    """Every wanted text with what is translated already. A text that changed a little keeps its old words, marked as in doubt."""
    import difflib

    head, old = read(file)
    forms = int(re.search(r"nplurals=(\d+)", head)[1])
    left = {k: t for k, t in old.items() if k not in wanted and t.done}
    out = []
    for key, text in wanted.items():
        new = Text(text.key, text.many, text.context)
        new.files = text.files
        if key in old:
            new.notes, new.done, new.doubt = old[key].notes, old[key].done, old[key].doubt
            if text.many and len(new.done) == 1:
                new.done, new.doubt = new.done * forms, True
        else:
            near = difflib.get_close_matches(text.key, [k[1] for k in left], 1, 0.85)
            if near:
                was = next(t for k, t in left.items() if k[1] == near[0])
                new.done, new.doubt = (was.done * forms)[: forms if text.many else 1], True
        out.append(new)
    return head, forms, out


def wrong(text):
    """What a translation may not do: name a value that is not there, or leave one out."""
    if not text.finished():
        return None
    asked = {frozenset(NAME.findall(t)) for t in (text.key, text.many or text.key)}
    most = frozenset().union(*asked)
    for done in text.done:
        has = frozenset(NAME.findall(done))
        # "One file" may leave the number out.
        if not (has <= most and most - has <= {"{n}"}):
            return f"{text.key!r}: {', '.join(sorted(most ^ has))} is not in both"
    return None


def for_desktop(languages):
    """data/ with the translations of every language, as (file, text)."""

    def said(texts, text):
        found = texts.get((None, text))
        return found.done[0] if found and found.finished() else None

    for file in sorted(DATA.glob("**/*.desktop")):
        source = re.sub(r"^\w+\[\w+\]=.*\n", "", file.read_text(), flags=re.M)

        def line(m):
            more = [f"{m[1]}[{code}]={words}" for code, texts in languages.items() if (words := said(texts, m[2]))]
            return "\n".join([m[0], *more])

        yield file, DESKTOP.sub(line, source)
    for file in [*DATA.glob("*.metainfo.xml"), *DATA.glob("*.policy")]:
        source = re.sub(r'^ *<(\w+) xml:lang="[^"]*">[^\n]*</\1>\n', "", file.read_text(), flags=re.M)

        def lines(m):
            more = [f'{m[1]}<{m[2]} xml:lang="{code.replace("_", "-")}">{words}</{m[2]}>' for code, texts in languages.items() if (words := said(texts, m[3]))]
            return "\n".join([m[0], *more])

        yield file, XML.sub(lines, source)


def main():
    check = "--check" in sys.argv
    stale, bad = [], False

    def put(file, text):
        if not file.exists() or file.read_text() != text:
            stale.append(file.relative_to(ROOT))
            if not check:
                file.write_text(text)

    wanted = dict(sorted(collect().items(), key=lambda t: (min(t[1].files), t[1].key)))
    top = 'msgid ""\nmsgstr ""\n"Project-Id-Version: Obsidra\\n"\n"Content-Type: text/plain; charset=UTF-8\\n"\n"Plural-Forms: nplurals=2; plural=(n != 1);\\n"\n'
    put(PO / "obsidra.pot", "\n".join([top, *(t.write(2) for t in wanted.values())]))
    languages = {}
    for file in sorted(PO.glob("*.po")):
        head, forms, texts = merge(file, wanted)
        put(file, "\n".join([head + "\n", *(t.write(forms) for t in texts)]))
        for trouble in filter(None, map(wrong, texts)):
            print(f"{file.name}: {trouble}")
            bad = True
        done, doubt = sum(t.finished() for t in texts), sum(t.doubt for t in texts)
        print(f"{file.stem}: {done} of {len(texts)} texts" + (f", {doubt} in doubt" if doubt else ""))
        if done >= SHIPPED * len(texts):
            languages[file.stem] = {t.id(): t for t in texts}
            for text in texts if "-v" in sys.argv else []:
                if not text.finished():
                    print(f"    {text.key}")
    names = re.sub(r' *<file compressed="true">\w+\.po</file>\n', "", LIST.read_text())
    ours = "".join(f'    <file compressed="true">{code}.po</file>\n' for code in languages)
    put(LIST, names.replace("  </gresource>", ours + "  </gresource>", 1))
    for file, text in for_desktop(languages):
        put(file, text)
    print(f"{len(wanted)} texts")
    if check and stale:
        print("not up to date, run scripts/texts.py:", *stale)
    return bad or check and bool(stale)


if __name__ == "__main__":
    sys.exit(main())
