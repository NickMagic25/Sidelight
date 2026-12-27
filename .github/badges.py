#!/usr/bin/env python3
"""Draws the front page's release, downloads and licence badges, so no outside badge service has to be up.

Usage: badges.py <folder>. Needs `gh` signed in (GH_TOKEN on GitHub's machines).
"""
import pathlib
import subprocess
import sys

REPO = "repos/second-light/sidelight"
# Verdana 11px letter widths; anything not listed is as wide as a digit.
WIDTHS = {".": 4, "-": 5, "a": 6.6, "c": 5.7, "d": 6.9, "e": 6.6, "i": 3, "k": 6.5, "l": 3, "n": 7,
          "o": 6.7, "r": 4.7, "s": 5.7, "v": 6.5, "w": 9, "G": 8.5, "L": 6.1, "M": 9.3, "P": 6.6}


def gh(path, jq):
    return subprocess.run(["gh", "api", "--paginate", path, "--jq", jq],
                          check=True, capture_output=True, text=True).stdout.split()


def short(n):
    """4279 -> 4.3k, as the old badge wrote it."""
    if n < 1000:
        return str(n)
    if n < 9950:
        return f"{n / 1000:.1f}".removesuffix(".0") + "k"
    return f"{round(n / 1000)}k" if n < 999500 else f"{n / 1e6:.1f}M"


def words(text, start, width):
    at = f'x="{(start + width / 2) * 10:.0f}" textLength="{(width - 10) * 10}"'
    return (f'<text {at} y="150" fill="#010101" fill-opacity=".3" aria-hidden="true">{text}</text>'
            f'<text {at} y="140">{text}</text>')


def badge(label, value):
    left, right = (round(sum(WIDTHS.get(c, 7) for c in t)) + 10 for t in (label, value))
    total = left + right
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{total}" height="20" role="img" '
            f'aria-label="{label}: {value}"><title>{label}: {value}</title>'
            f'<clipPath id="r"><rect width="{total}" height="20" rx="3"/></clipPath><g clip-path="url(#r)">'
            f'<rect width="{left}" height="20" fill="#2d333b"/>'
            f'<rect x="{left}" width="{right}" height="20" fill="#2c60d6"/></g>'
            f'<g fill="#fff" text-anchor="middle" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" '
            f'font-size="110" transform="scale(.1)">{words(label, 0, left)}{words(value, left, right)}</g></svg>\n')


def main(folder):
    tag = gh(f"{REPO}/releases/latest", ".tag_name")[0]
    total = sum(map(int, gh(f"{REPO}/releases", ".[].assets[].download_count")))
    out = pathlib.Path(folder)
    out.mkdir(parents=True, exist_ok=True)
    for name, label, value in (("release", "release", tag), ("downloads", "downloads", short(total)),
                               ("licence", "licence", "GPL-3.0")):
        (out / f"{name}.svg").write_text(badge(label, value))
        print(f"{name}: {value}")


if __name__ == "__main__":
    assert [short(n) for n in (999, 1000, 4279, 9999, 12345)] == ["999", "1k", "4.3k", "10k", "12k"]
    main(sys.argv[1])
