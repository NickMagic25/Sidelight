#!/usr/bin/env python3
"""Adds the latest GitHub release to the Linux metainfo file (run by hand after a release that has Linux builds).

Starts from the metainfo file attached to an earlier release, or the repository's own when none has one, and writes
`upload/<app id>.metainfo.xml` with a <release> entry for the latest release first in <releases>: its version (the
release's tag without its "v"), date, page and notes (each "## " heading a paragraph, each "- " or "* " line a list
item with its bold, code and links as plain text, up to "New Contributors" or the update summary). Does nothing when
the file already lists that version.
"""
import html
import json
import pathlib
import re
import subprocess
import sys
import urllib.request

REPO = "second-light/sidelight"
NAME = "io.github.second-light.Sidelight.metainfo.xml"
OUT = pathlib.Path("upload") / NAME


def fetch(url):
    request = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json"})
    with urllib.request.urlopen(request) as answer:
        return answer.read()


def plain(text):
    """Markdown's links, bold and code as plain text: AppStream descriptions have no bold or links."""
    text = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"\*\*(.+?)\*\*", r"\1", text).replace("`", "")
    return html.escape(text, quote=False)


def notes(body):
    parts, items = [], []

    def end_list():
        if items:
            parts.append("<ul>\n" + "".join(f"<li>{i}</li>\n" for i in items) + "</ul>")
            items.clear()

    for line in body.replace("\r", "").splitlines():
        if "New Contributors" in line or line.startswith("<!--"):
            break
        if line.startswith("## "):
            end_list()
            parts.append(f"<p>{plain(line[3:])}</p>")
        elif line.startswith(("- ", "* ")):
            items.append(plain(re.sub(r" in https://github\.com.*", "", line[2:])))
        else:
            end_list()
    end_list()
    return "\n".join(parts)


def main():
    releases = json.loads(fetch(f"https://api.github.com/repos/{REPO}/releases"))
    latest = releases[0]
    version, date = latest["tag_name"].removeprefix("v"), latest["published_at"].split("T")[0]
    print(f"Latest version: {version} ({date})")

    attached = next((a["browser_download_url"] for r in releases for a in r.get("assets", [])
                     if a["name"].endswith(".metainfo.xml")), None)
    text = fetch(attached).decode() if attached else pathlib.Path("package/linux", NAME).read_text()
    if f'version="{version}"' in text:
        print("Latest release already present, nothing to do")
        return
    entry = (f'<release version="{version}" date="{date}">\n<url type="details">{latest["html_url"]}</url>\n'
             f'<description>\n{notes(latest["body"] or "")}\n</description>\n</release>\n')
    text = text.replace("<releases>", "<releases>\n" + entry, 1)

    OUT.parent.mkdir(exist_ok=True)
    OUT.write_text(text)
    subprocess.run(["xmllint", "--format", str(OUT), "--output", str(OUT)], check=True)
    print(f"Updated metainfo written to {OUT}")


if __name__ == "__main__":
    sys.exit(main())
