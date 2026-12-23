#!/usr/bin/env python3
"""Writes THIRD-PARTY-LICENSES.txt: the licences of all libraries built into the program. Run it after changing Cargo.lock."""
import collections, json, pathlib, re, subprocess

root = pathlib.Path(__file__).resolve().parent.parent
run = lambda *args: subprocess.run(["cargo", *args], cwd=root, check=True, capture_output=True, text=True).stdout
tree = run("tree", "--locked", "-e", "normal", "--target", "x86_64-unknown-linux-gnu", "--prefix", "none", "-f", "{p}")
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
packages = [p for p in json.loads(run("metadata", "--locked", "--format-version", "1"))["packages"]
            if p["source"] and (p["name"], "v" + p["version"]) in used]

texts, bare = collections.defaultdict(list), []
for p in sorted(packages, key=lambda p: (p["name"], p["version"])):
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.rglob("*")) if f.is_file() and f.suffix not in (".rs", ".py")
             and re.match(r"(?i)(un)?licen[cs]e|copying|notice|copyright|ofl", f.name)]
    for f in files:
        text = f.read_text("utf-8", "replace").strip()
        name = f"{p['name']} {p['version']}" + ("" if f.parent == folder else f" ({f.parent.relative_to(folder)})")
        if name not in texts[text]:
            texts[text].append(name)
    if not files:
        bare.append(p["name"])

out = ["Obsidra is built with these libraries. Their licences follow below.\n"]
out += [f"{p['name']} {p['version']}: {p['license'] or 'see below'}"
        + (f", {', '.join(re.sub(r' *<.*?>', '', a) for a in p['authors'])}" if p["name"] in bare and p["authors"] else "")
        + (f", {p['repository']}" if p["repository"] else "")
        for p in sorted(packages, key=lambda p: (p["name"], p["version"]))]
for text, names in sorted(texts.items(), key=lambda t: t[1][0]):
    out += ["\n" + "=" * 80, ", ".join(names), "=" * 80 + "\n", text]
(root / "THIRD-PARTY-LICENSES.txt").write_text("\n".join(out) + "\n")
print(f"{len(packages)} libraries, {len(texts)} texts. Without a text of their own: {', '.join(bare) or 'none'}")
