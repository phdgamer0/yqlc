#!/usr/bin/env python3
"""Split docs/BOOK.md into one mdBook chapter per `## ` heading (book/src/)."""
import pathlib
import re

root = pathlib.Path(__file__).resolve().parent
lines = (root.parent / "docs" / "BOOK.md").read_text().split("\n")
src = root / "src"
src.mkdir(exist_ok=True)
for old in src.glob("*.md"):
    old.unlink()


def slug(text):
    # GitHub-style anchor, which is what BOOK.md's links use
    text = re.sub(r"[^\w\s-]", "", text.strip().lower())
    return text.replace(" ", "-")


# Pass 1: chapters (outside code fences) and where each heading lands.
chapters = []  # [title, file, lines]; None for the dropped contents list
anchors = {}
seen = {}
fence = False
for ln in lines:
    if ln.startswith("```"):
        fence = not fence
    m = None if fence else re.match(r"(#{2,6}) (.*)", ln)
    if m and len(m.group(1)) == 2:
        title = m.group(2)
        if title == "Contents":
            chapters.append(None)  # the sidebar replaces it
            continue
        chapters.append([title, f"{len(chapters):02d}-{slug(title)}.md", []])
    if m:
        a = slug(m.group(2))
        n = seen.get(a, 0)
        seen[a] = n + 1
        if n:
            a = f"{a}-{n}"
        if chapters[-1] is not None:
            anchors[a] = chapters[-1][1]
    if chapters and chapters[-1] is not None:
        chapters[-1][2].append(ln)

chapters = [c for c in chapters if c]
link = re.compile(r"\]\(#([^)]+)\)")


def fix(m):
    if m.group(1) not in anchors:
        raise SystemExit(f"BOOK.md links to a missing anchor: #{m.group(1)}")
    return f"]({anchors[m.group(1)]}#{m.group(1)})"


# Pass 2: write chapters, promoting headings one level (## -> #).
summary = ["# Summary", ""]
for title, fname, body in chapters:
    out, fence = [], False
    for ln in body:
        if ln.startswith("```"):
            fence = not fence
        elif not fence:
            if ln.startswith("##"):
                ln = ln[1:]
            ln = link.sub(fix, ln)
        out.append(ln)
    (src / fname).write_text("\n".join(out).rstrip() + "\n")
    summary.append(f"- [{title}]({fname})")
(src / "SUMMARY.md").write_text("\n".join(summary) + "\n")
print(f"{len(chapters)} chapters, {len(anchors)} anchors")
