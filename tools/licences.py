#!/usr/bin/env python3
"""Writes THIRD_PARTY_LICENSES.txt, the licence notices that go out with every download: Sidelight's own, every Rust
library built into its programs (the carried ones in 3rdparty/ too), Rust's standard library, every Go module built
into the Tailscale helper, and the other parts listed in PARTS. Go comes from $GO, else the PATH, as in build.sh.
The server's web image is Caddy's, so the same is written for Caddy beside that image's Dockerfile.

    python3 tools/licences.py            write the file (run after any change to the libraries)
    python3 tools/licences.py --check    fail if the file is out of date or a library's notice is missing

A library that ships no licence file needs one in tools/licences/, named after its repository (owner-name.txt).
Any other licence file kept in the repository must be in PARTS, or it stops."""
import glob
import html
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "THIRD_PARTY_LICENSES.txt")
WEB = os.path.join(ROOT, "apps", "sidelight-web")
HELPER = os.path.join(ROOT, "tools", "sidelight-tailnet")
# What the release workflow builds, by Rust's names and by Go's.
TARGETS = {
    "aarch64-apple-darwin": "darwin/arm64",
    "x86_64-apple-darwin": "darwin/amd64",
    "x86_64-pc-windows-gnu": "windows/amd64",
    "x86_64-unknown-linux-gnu": "linux/amd64",
    "aarch64-unknown-linux-gnu": "linux/arm64",
}
# Built into the downloads without being libraries: what to call each, and where its notice is.
PARTS = [
    ("Wording and translations from Impactor", "locales/NOTICE"),
    ("The picture in the Mac disk image, from Impactor", "package/macos/NOTICE"),
    ("Inter, the app's font", "apps/sidelight/src/appearance/Inter-LICENSE.txt"),
    ("Hack, the app's fixed-width font", "apps/sidelight/src/appearance/HACK_LICENSE"),
    ("ElleKit, for apps with tweaks", "tools/licences/ellekit.txt"),
    ("AppImage's runtime, the start of each Linux AppImage", "tools/licences/appimage-runtime.txt"),
    ("mingw-w64, built into the Windows programs", "tools/licences/mingw-w64.txt"),
]
# The standard library's own crates; its credits page names every other one.
STANDARD = re.compile(
    r"alloc|core|std|std_detect|compiler_builtins|panic_\w+|proc_macro|profiler_builtins|sysroot|test|unwind"
    r"|rustc_std_workspace_\w+"
)
NAMED_LIKE_A_LICENCE = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense)", re.I)
NOT_BUILT = {".git", "target", "tests", "test", "benches", "examples", "fuzz"}
CODE = (".rs", ".py", ".go", ".sh", ".toml")
RULE = "=" * 78
# Curly quotes and straight ones are the same words.
QUOTES = str.maketrans({"\u201c": '"', "\u201d": '"', "\u2018": "'", "\u2019": "'"})


used = set()


def fail(message):
    sys.exit("licences.py: " + message)


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        lines = [line.rstrip() for line in f.read().splitlines()]
    return "\n".join(lines).strip("\n")


def kept(path):
    """A notice kept in the repository."""
    if not os.path.isfile(os.path.join(ROOT, path)):
        fail(f"no licence notice: {path} is missing")
    used.add(path)
    text = read(os.path.join(ROOT, path))
    if re.search(r"<year> <(copyright holders?|owner)>|\[year\] \[fullname\]", text):
        fail(f"{path} still has a blank where the copyright holder goes")
    return text


def output(command, folder, **settings):
    try:
        run = subprocess.run(command, cwd=folder, capture_output=True, text=True, env={**os.environ, **settings})
    except FileNotFoundError:
        fail(f"no {command[0]}: put it on the PATH (for Go, $GO works too)")
    if run.returncode:
        fail(" ".join(command[:2]) + " failed:\n" + run.stderr)
    return run.stdout


def one_rust():
    """Rust's credits change with its version, so the file is only right for the one the releases are built with."""
    wanted = re.search(r'^channel = "([^"]+)"', read(os.path.join(ROOT, "rust-toolchain.toml")), re.M)[1]
    running = output(["rustc", "--version"], ROOT).split()[1]
    if running != wanted:
        fail(
            f"this is Rust {running}, but Sidelight is built with {wanted} (rust-toolchain.toml): run rustup toolchain"
            " install here, with RUSTUP_TOOLCHAIN not set"
        )


def built_in():
    """Every package that ends up inside a program on some target: the programs' normal dependencies, followed
    down. Build tools and macros run while building and aren't in the download."""
    found = {}
    for target in TARGETS:
        command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
        data = json.loads(output(command, ROOT))
        packages = {p["id"]: p for p in data["packages"]}
        nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
        waiting = [i for i in data["workspace_members"] if has(packages[i], "bin") and not carried(packages[i])]
        seen = set()
        while waiting:
            this = waiting.pop()
            if this in seen:
                continue
            seen.add(this)
            found[this] = packages[this]
            for dep in nodes[this]["deps"]:
                normal = any(kind["kind"] is None for kind in dep["dep_kinds"])
                if normal and not has(packages[dep["pkg"]], "proc-macro"):
                    waiting.append(dep["pkg"])
    return sorted(found.values(), key=lambda p: (p["name"], p["version"]))


def has(package, kind):
    return any(kind in target["kind"] for target in package["targets"])


def carried(package):
    return "3rdparty" in os.path.relpath(package["manifest_path"], ROOT).split(os.sep)


def own_files(package):
    """The licence files a package brings with it, those of C code carried inside it too."""
    top = os.path.dirname(package["manifest_path"])
    files = []
    for folder, folders, names in os.walk(top):
        folders[:] = sorted(f for f in folders if f not in NOT_BUILT)
        inside = os.path.basename(folder).lower() in ("licenses", "licences")
        for name in sorted(names):
            if (inside or NAMED_LIKE_A_LICENCE.match(name)) and not name.endswith(CODE):
                files.append(os.path.join(folder, name))
    stated = package.get("license_file")
    if stated and os.path.normpath(os.path.join(top, stated)) not in files:
        files.append(os.path.normpath(os.path.join(top, stated)))
    return [(os.path.relpath(f, top).replace(os.sep, "/"), read(f)) for f in files]


def repository_file(package):
    """tools/licences/<owner>-<repository>.txt, or <library>.txt for one that names no repository."""
    source = package["source"] or ""
    source = package["repository"] or (source if source.startswith("git+") else "")
    match = re.search(r"github\.com/([^/]+)/([^/#?]+)", source)
    name = f"{match[1]}-{match[2].removesuffix('.git')}" if match else package["name"]
    return f"tools/licences/{name}.txt"


def go_modules(source, tags, program, systems):
    """(module, file, text) for all the Go code a program is built from, on every system: Go's own list, so nothing a
    system alone uses is missed. Each package's notices are those beside it and above it, up to its module's folder."""
    go = os.environ.get("GO", "go")
    listed = "{{with .Module}}{{if not .Main}}{{.Path}} {{.Version}}\t{{.Dir}}\t{{$.Dir}}{{end}}{{end}}"
    root = output([go, "env", "GOROOT"], source).strip()
    found = {("Go's own library", "LICENSE", read(os.path.join(root, "LICENSE")))}
    for system in systems:
        goos, goarch = system.split("/")
        settings = {"GOOS": goos, "GOARCH": goarch, "CGO_ENABLED": "0", "GOTOOLCHAIN": "local"}
        packages = output([go, "list", "-deps", "-tags", tags, "-f", listed, program], source, **settings)
        for line in filter(None, packages.split("\n")):
            module, top, folder = line.split("\t")
            notices = []
            while len(folder) >= len(top):
                notices += [os.path.join(folder, n) for n in os.listdir(folder) if NAMED_LIKE_A_LICENCE.match(n)]
                folder = os.path.dirname(folder)
            notices = [n for n in notices if os.path.isfile(n) and not n.endswith(CODE)]
            if not any(os.path.dirname(n) == top for n in notices):
                fail(f"no licence notice for the Go module {module}")
            found |= {(module, os.path.relpath(n, top).replace(os.sep, "/"), read(n)) for n in notices}
    return sorted(found)


def standard_library(libraries):
    """(library, file, text) for Rust's standard library and the libraries inside it, from the credits page that comes
    with the compiler. No version numbers, so a new Rust changes this only when a licence or a library changes. The page
    leaves a few out: those come from the same library in `libraries` (the programs' own), or from tools/licences/."""
    rust = output(["rustc", "--print", "sysroot"], ROOT).strip()
    credits = read(os.path.join(rust, "share", "doc", "rust", "COPYRIGHT-library.html"))
    own, others = credits.split('<h2 id="in-tree-files">')[1].split('<h2 id="out-of-tree-dependencies">')
    own = [" ".join(line.split()) for line in html.unescape(re.sub(r"<[^>]+>", "", own)).split("\n")]
    texts = {"credits": "\n".join(line for line in own if line)}
    for path in sorted(glob.glob(os.path.join(rust, "share", "doc", "rust", "licenses", "*.txt"))):
        name = os.path.basename(path)[:-4]
        if name in texts["credits"]:
            # The holders are in the credits: these forms leave them blank.
            texts[name] = re.sub(r"Copyright \(c\) <year>.*\n", "", read(path))
    found = {("Rust's standard library", name, text) for name, text in texts.items()}
    builtins = kept("tools/licences/rust-lang-compiler-builtins.txt")
    found.add(("Rust's standard library: compiler_builtins", "licence", builtins))
    crates = set()
    for system in {target.split("-", 1)[1] for target in TARGETS}:
        built = glob.glob(os.path.join(rust, "lib", "rustlib", "*-" + system, "lib", "lib*.rlib"))
        if not built:
            fail(f"Rust has nothing for {system}: rustup target add x86_64-{system}")
        crates |= {re.sub(r"-[0-9a-f]+\.rlib$", "", os.path.basename(path)[3:]) for path in built}
    for crate in crates:
        if STANDARD.fullmatch(crate):
            continue
        pages = [p for p in others.split("<h3>")[1:] if re.match(r"\W*" + crate.replace("_", "[-_]") + r"-\d", p)]
        printed = re.compile(r"<code>([^<]+)</code></summary>\s*<pre>(.*?)</pre>", re.DOTALL)
        notices = [(name, html.unescape(text)) for page in pages for name, text in printed.findall(page)]
        notices = notices or [(name, text) for library, name, text in libraries if library.split()[0] == crate]
        notices = notices or [("licence", kept(f"tools/licences/{crate}.txt"))]
        for name, text in notices:
            found.add((f"Rust's standard library: {crate}", name, text.strip("\n")))
    return sorted(found)


def forgotten():
    """Licence files kept in the repository that went into nothing."""
    files = output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], ROOT).split("\0")
    # Those in 3rdparty/ come with their library.
    elsewhere = re.compile(r"3rdparty/|(.*/)?THIRD_PARTY_LICENSES|(.*/)?tests/")
    notice = re.compile(r"tools/licences/|.*(licen[cs]e|copying|notice)[^/]*$", re.I)
    ours = (f for f in files if notice.match(f) and not elsewhere.match(f) and not f.endswith(CODE))
    return sorted(f for f in ours if f not in used and os.path.isfile(os.path.join(ROOT, f)))


# A line naming who holds a copyright. A licence's own blank form ("[yyyy]") isn't one.
COPYRIGHT = re.compile(r"\s*(?:Portions )?(?:Copyright (?:\([cC]\)|©|\d|[A-Z])|©)")
BLANK = re.compile(r"\[yyyy\]|\{yyyy\}|<year>")


# Apache's appendix, after its terms: how to put the licence on work of one's own.
APPENDIX = re.compile(r"\s*APPENDIX: How to apply the Apache License.*?limitations under the License\.", re.DOTALL)


def terms_key(terms):
    """The words two copies of the same terms share."""
    return " ".join(APPENDIX.sub("", terms).replace("http://", "https://").translate(QUOTES).split())


def terms_and_holders(text):
    """A licence text as its terms and its copyright lines, so one set of terms is printed once for all."""
    terms, holders = [], []
    for line in text.split("\n"):
        if COPYRIGHT.match(line) and not BLANK.search(line):
            holders.append(line.strip())
        else:
            terms.append(line)
    return "\n".join(terms).strip("\n"), tuple(holders)


def licence_sections(found):
    """found: (library, file, text). A section for each set of terms, every copyright line kept beside its library."""
    groups = {}
    for library, name, text in found:
        key = terms_key(terms_and_holders(text)[0])
        groups.setdefault(key, []).append((library, name, text))
    out = []
    for members in sorted(groups.values(), key=lambda group: (group[0][0], group[0][1])):
        out += [RULE, "For: " + ", ".join(f"{library} ({name})" for library, name, _ in members), RULE, ""]
        # Texts that differ only in spacing are one: printed as they are.
        if len({" ".join(text.split()) for _, _, text in members}) == 1:
            out += [members[0][2], ""]
            continue
        holders = {}
        for library, _, text in members:
            lines = terms_and_holders(text)[1]
            if lines:
                holders.setdefault(lines, []).append(library)
        if holders:
            out += ["The same terms for each, with these copyright lines:", ""]
            for lines, libraries in holders.items():
                out += [", ".join(dict.fromkeys(libraries)) + ":"] + ["    " + line for line in lines]
            out.append("")
        out += [terms_and_holders(members[0][2])[0], ""]
    return out


def write():
    libraries, found, missing = [], [], []
    for package in built_in():
        files = own_files(package)
        if package["source"] is None and not carried(package):
            if not files:
                continue  # Sidelight's own, under its own licence
            # With forward slashes, as git lists files: forgotten() compares the two, on Windows too.
            folder = os.path.relpath(os.path.dirname(package["manifest_path"]), ROOT).replace(os.sep, "/")
            used.update(f"{folder}/{name}" for name, _ in files)
        label = f"{package['name']} {package['version']}"
        # One for the library itself: a file of C code carried inside it doesn't count.
        if not any("/" not in name and not name.lower().startswith("notice") for name, _ in files):
            extra = repository_file(package)
            if os.path.isfile(os.path.join(ROOT, extra)):
                files.append(("licence", kept(extra)))
            else:
                missing.append(f"{label}: add {extra}")
        declared = package.get("license") or "see its licence below"
        libraries.append(f"{label}: {declared}" + (" (carried in 3rdparty/, with changes)" if carried(package) else ""))
        found += [(label, name, text) for name, text in files]
    if missing:
        fail("no licence notice for:\n  " + "\n  ".join(missing))

    tags = re.search(r"^TAGS=(\S+)", read(os.path.join(HELPER, "build.sh")), re.M)[1]
    go, standard = go_modules(HELPER, tags, ".", TARGETS.values()), standard_library(found)
    out = [
        "Licences of Sidelight and of everything built into its downloads",
        "",
        "Sidelight is under the GNU General Public License 3.0, printed below. Its source code is at",
        "https://github.com/second-light/sidelight",
        "",
        "Contents: Sidelight's licence; the other parts built in; the libraries; the libraries' licence texts.",
        "",
    ]
    for title, path in [("Sidelight", "LICENSE")] + PARTS:
        out += [RULE, title, RULE, "", kept(path), ""]
    for title, names in (
        ("The Rust libraries", libraries),
        ("Rust's standard library, and the libraries inside it", sorted({name for name, _, _ in standard})),
        ("The Go modules in the Tailscale helper", sorted({name for name, _, _ in go})),
    ):
        out += [RULE, f"{title} ({len(names)})", RULE, ""] + names + [""]
    left = forgotten()
    if left:
        fail("licence files in no download (add each to PARTS, or bin it):\n  " + "\n  ".join(left))
    return "\n".join(out + licence_sections(found + standard + go))


def caddy():
    """The web image's own file: Caddy, in the version its Dockerfile names, and the Go modules built into it."""
    version = re.search(r"^FROM caddy:([\d.]+)-", read(os.path.join(WEB, "Dockerfile")), re.M)[1]
    module = f"github.com/caddyserver/caddy/v2@v{version}"
    source = json.loads(output([os.environ.get("GO", "go"), "mod", "download", "-json", module], WEB))["Dir"]
    found = go_modules(source, "nobadger,nomysql,nopgx", "./cmd/caddy", ("linux/amd64", "linux/arm64"))
    names = sorted({name for name, _, _ in found})
    rust = output(["rustc", "--print", "sysroot"], ROOT).strip()
    gpl = read(os.path.join(rust, "share", "doc", "rust", "licenses", "GPL-2.0-only.txt"))
    return "\n".join(
        [
            f"Licences of Caddy {version}, which serves the web page, and of everything built into it",
            "",
            "Sidelight's own is in LICENSE, beside this file. Caddy's source code is at",
            "https://github.com/caddyserver/caddy",
            "",
            "The rest of the image is Alpine Linux, as in Caddy's own image. /lib/apk/db/installed in it lists every package",
            "with its version, web address and licence (the lines starting P, V, U and L). Their source code is at",
            "https://git.alpinelinux.org/aports. Those under the GNU General Public License 2.0, such as BusyBox, are under",
            "the terms printed first below.",
            "",
            RULE, "Alpine Linux's packages under the GNU General Public License 2.0", RULE, "", gpl, "",
            RULE, f"The Go modules in Caddy ({len(names)})", RULE, "", *names, "",
        ]
        + licence_sections([("Caddy", "LICENSE", read(os.path.join(source, "LICENSE"))), *found])
    )


def main():
    workflow = read(os.path.join(ROOT, ".github", "workflows", "release.yml"))
    unknown = sorted(set(re.findall(r"\btarget: ([a-z0-9_]+-[\w-]+)", workflow)) - set(TARGETS))
    if unknown:
        fail("release.yml builds for targets this script doesn't know: " + ", ".join(unknown))
    one_rust()
    home = os.path.expanduser("~")
    for path, text in ((OUT, write()), (os.path.join(WEB, "THIRD_PARTY_LICENSES.txt"), caddy())):
        name = os.path.relpath(path, ROOT)
        if len(home) > 1 and home in text:
            fail("the file would hold a folder of this computer")
        if "--check" not in sys.argv[1:]:
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                f.write(text + "\n")
            print(f"wrote {name}")
        elif not os.path.isfile(path) or read(path) != text.strip("\n"):
            fail(f"{name} is out of date: run python3 tools/licences.py and commit it")
        else:
            print(f"{name} is up to date")


if __name__ == "__main__":
    main()
