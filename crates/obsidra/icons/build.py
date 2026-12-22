#!/usr/bin/env python3
"""Turns drawings.txt into one SVG for each name and lists them in ../resources.gresource.xml.

GTK recolours fills, and only new versions recolour strokes, so every stroke becomes the outline
of itself here. All outlines of an icon turn the same way round, holes the other way: with the
non-zero rule they add up without seams. Needs nothing but Python; needed only after a change."""

import math
import pathlib
import re

HERE = pathlib.Path(__file__).resolve().parent
HALF = 0.6  # half the weight of a stroke
FACE = 0.32
LIST = HERE.parent / "resources.gresource.xml"


def read(text):
    """name -> [(kind, rest)], in the order of the file."""
    found, names = {}, []
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        if line[0] != " ":
            names = line.split()
            for name in names:
                assert name not in found, f"line {number}: {name} is drawn twice"
                found[name] = []
        else:
            kind, _, rest = line.strip().partition(" ")
            assert kind in ("line", "face", "solid", "use", "mirror"), f"line {number}: what is {kind}?"
            for name in names:
                found[name].append((kind, rest))
    return found


def parse(d):
    """A path as [(closed, [segment])]; a segment is (from, to) or (from, to, centre, radius, sweep, large)."""
    words = re.findall(r"[A-Za-z]|-?[0-9.]+", d)
    subs, now, at, start, command, i = [], [], None, None, None, 0

    def number():
        nonlocal i
        i += 1
        return float(words[i - 1])

    while i < len(words):
        if words[i].isalpha():
            command = words[i]
            i += 1
        if command == "M":
            if now:
                subs.append((False, now))
            at = start = (number(), number())
            now = []
        elif command in "LHV":
            to = (number(), number()) if command == "L" else (number(), at[1]) if command == "H" else (at[0], number())
            now.append((at, to))
            at = to
        elif command == "A":
            r, _, _, large, sweep = (number() for _ in range(5))
            to = (number(), number())
            now.append(arc(at, to, r, large, sweep))
            at = to
        elif command == "Z":
            if math.dist(at, start) > 1e-6:
                now.append((at, start))
            subs.append((True, now))
            now, at = [], start
        elif command == "O":
            x, y, r = number(), number(), number()
            left, right = (x - r, y), (x + r, y)
            subs.append((True, [(left, right, (x, y), r, 1, 0), (right, left, (x, y), r, 1, 0)]))
        else:
            raise ValueError(f"{command} in {d}")
    if now:
        subs.append((False, now))
    return subs


def arc(p, q, r, large, sweep):
    dx, dy = q[0] - p[0], q[1] - p[1]
    chord = math.hypot(dx, dy)
    r = max(r, chord / 2)
    away = math.sqrt(max(r * r - chord * chord / 4, 0)) * (1 if large != sweep else -1)
    return (p, q, ((p[0] + q[0]) / 2 - dy / chord * away, (p[1] + q[1]) / 2 + dx / chord * away), r, int(sweep), int(large))


def tangent(s, end):
    if len(s) == 2:
        d = (s[1][0] - s[0][0], s[1][1] - s[0][1])
    else:
        x, y = s[end][0] - s[2][0], s[end][1] - s[2][1]
        d = (-y, x) if s[4] else (y, -x)
    long = math.hypot(*d)
    return (d[0] / long, d[1] / long)


def aside(p, t, by):
    return (p[0] + t[1] * by, p[1] - t[0] * by)


def corner(p, a, b, by):
    """Where the two edges beside a corner meet; the corner of a very sharp one is cut off."""
    sharp = 1 + a[0] * b[0] + a[1] * b[1]
    if sharp < 0.12:
        return [aside(p, a, by), aside(p, b, by)]
    return [(p[0] + (a[1] + b[1]) * by / sharp, p[1] - (a[0] + b[0]) * by / sharp)]


def smooth(a, b):
    return a[0] * b[0] + a[1] * b[1] > 0.995


def side(run, closed, by):
    """One edge of a stroke, as points with the radius, sweep and size of the arc that leads to each."""
    points = []
    joints = [corner(run[i][0], tangent(run[i - 1], 1), tangent(run[i], 0), by) if i or closed else [aside(run[0][0], tangent(run[0], 0), by)] for i in range(len(run))]
    last = joints[0] if closed else [aside(run[-1][1], tangent(run[-1], 1), by)]
    points += [(p, None) for p in joints[0]]
    for s, to in zip(run, joints[1:] + [last]):
        # An edge to the left of the direction lies outside an arc that turns clockwise on the screen.
        round_ = (s[3] + by * (1 if s[4] else -1), s[4], s[5]) if len(s) > 2 else None
        points.append((to[0], round_))
        points += [(p, None) for p in to[1:]]
    return points


def back(points):
    turned = []
    for i in range(len(points) - 1, -1, -1):
        into = points[i + 1][1] if i + 1 < len(points) else None
        turned.append((points[i][0], into and (into[0], 1 - into[1], into[2])))
    return turned


def area(points):
    total = 0
    for i, (q, round_) in enumerate(points):
        p = points[i - 1][0]
        total += p[0] * q[1] - q[0] * p[1]
        if round_:
            c = arc(p, q, round_[0], round_[2], round_[1])[2]
            angle = (math.atan2(q[1] - c[1], q[0] - c[0]) - math.atan2(p[1] - c[1], p[0] - c[0])) % (2 * math.pi)
            angle = angle if round_[1] else angle - 2 * math.pi
            total += round_[0] ** 2 * (angle - math.sin(angle))
    return total / 2


def stroke(closed, run):
    # A round piece that meets something at an angle ends there; the wedge between them is a piece of its own.
    broken = [i for i in range(0 if closed else 1, len(run)) if not smooth(tangent(run[i - 1], 1), tangent(run[i], 0)) and max(len(run[i - 1]), len(run[i])) > 2]
    if broken:
        loops = []
        ends = broken + [broken[0] + len(run)] if closed else [0] + broken + [len(run)]
        for a, b in zip(ends, ends[1:]):
            loops += stroke(False, [run[i % len(run)] for i in range(a, b)])
        for i in broken:
            a, b, p = tangent(run[i - 1], 1), tangent(run[i], 0), run[i][0]
            by = HALF if a[0] * b[1] - a[1] * b[0] > 0 else -HALF
            loops.append(turned([(q, None) for q in [p, aside(p, a, by), *corner(p, a, b, by), aside(p, b, by)]], True))
        return loops
    left, right = side(run, closed, HALF), side(run, closed, -HALF)
    if closed:
        pair = sorted((left, right), key=lambda e: -abs(area(e)))
        return [turned(pair[0], True), turned(pair[1], False)]
    return [turned(left + back(right), True)]


def turned(points, positive):
    return points if (area(points) > 0) == positive else back(points)


def inside(p, points):
    hit = False
    for i, (b, _) in enumerate(points):
        a = points[i - 1][0]
        if (a[1] > p[1]) != (b[1] > p[1]) and p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]:
            hit = not hit
    return hit


def fill(subs):
    loops = [[(run[0][0], None)] + [(s[1], s[3:] if len(s) > 2 else None) for s in run] for _, run in subs]
    return [turned(l, sum(inside(l[0][0], o) for o in loops if o is not l) % 2 == 0) for l in loops]


def short(n):
    return f"{n:.2f}".rstrip("0").rstrip(".").replace("-0.", "-.").removeprefix("0") or "0"


def write(loops):
    out = []
    for points in loops:
        for i, (p, round_) in enumerate(points):
            to = f"{short(p[0])} {short(p[1])}"
            if i == 0:
                out.append(f"M{to}")
            elif round_:
                out.append(f"A{short(round_[0])} {short(round_[0])} 0 {round_[2]} {round_[1]} {to}")
            else:
                out.append(f"L{to}")
        out.append("Z")
    return "".join(out)


def flip(subs):
    x = lambda p: (16 - p[0], p[1])
    return [(closed, [(x(s[0]), x(s[1])) if len(s) == 2 else (x(s[0]), x(s[1]), x(s[2]), s[3], 1 - s[4], s[5]) for s in run]) for closed, run in subs]


def shapes(name, drawings):
    for kind, rest in drawings[name]:
        if kind == "use":
            yield from shapes(rest, drawings)
        elif kind == "mirror":
            yield from ((k, flip(subs)) for k, subs in shapes(rest, drawings))
        else:
            yield kind, parse(rest)


def svg(name, drawings):
    faint, full = [], []
    for kind, subs in shapes(name, drawings):
        if kind == "line":
            full += [loop for closed, run in subs for loop in stroke(closed, run)]
        else:
            (faint if kind == "face" else full).extend(fill(subs))
    # A plain icon keeps its own colour, so it has to show on light and dark.
    ink = "#222" if name.endswith(("-symbolic", "-rtl")) else "#87929a"
    body = f'<path fill="{ink}" fill-opacity="{FACE}" d="{write(faint)}"/>' if faint else ""
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">{body}<path fill="{ink}" d="{write(full)}"/></svg>\n'


def main():
    drawings = read((HERE / "drawings.txt").read_text())
    names = [n for n in drawings if n[0] != "@"]
    for name in names:
        (HERE / f"{name}.svg").write_text(svg(name, drawings))
    for old in HERE.glob("*.svg"):
        if old.stem not in names:
            print(f"{old.name} is not in drawings.txt: draw it there, or delete it")
    lines = [f'    <file alias="icons/scalable/actions/{n}.svg">{n}.svg</file>\n' for n in sorted(p.stem for p in HERE.glob("*.svg"))]
    text = LIST.read_text()
    text = re.sub(r' *<file alias="icons/scalable/actions/[^\n]*\n', "", text)
    LIST.write_text(text.replace('    <file alias="icons/scalable/apps/', "".join(lines) + '    <file alias="icons/scalable/apps/', 1))
    print(f"{len(names)} icons")


if __name__ == "__main__":
    main()
