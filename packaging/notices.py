"""Collect Rust notices after a native cargo build --release --locked."""

import json
import os
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/src"
WORKSPACE = {"vcat", "vcat-controls", "vcat-decode", "vcat-render"}
DOCUMENT = re.compile(
    r"(?:licen[cs]es?|unlicense|copying|copyright|patents|notices?|third[-_]party)"
    r"(?:[-_][\w.-]+)?(?:\.(?:md|rst|txt))?", re.IGNORECASE
)


def dependencies():
    # The trailing separator isolates Cargo's optional (*) marker.
    tree = subprocess.check_output(
        [
            "cargo", "tree", "--offline", "--locked", "--color", "never",
            "--prefix", "none", "--edges", "normal,build", "--format", "{p}|{l}|{r}|",
        ],
        cwd=ROOT,
        encoding="utf-8",
    )
    packages = set()
    for row in tree.splitlines():
        package, license_id, repository, _ = row.split("|")
        name, version = package.split()[:2]
        if name not in WORKSPACE:
            packages.add((name, version.removeprefix("v"), license_id, repository))
    return sorted(packages)


def supplement(crate):
    # A workspace license may be omitted from a published crate. Match its
    # upstream revision so a dependency update cannot silently reuse old terms.
    info = crate / ".cargo_vcs_info.json"
    if info.is_file():
        revision = json.loads(info.read_text(encoding="utf-8"))["git"]["sha1"]
        for path in (ROOT / "packaging/notices").glob("*.txt"):
            text = path.read_text(encoding="utf-8")
            if f"/{revision}/" in text:
                return text
    raise SystemExit(f"No license text for {crate.name}. Review its sources in packaging/notices.")


def documents(crate):
    texts = {}
    for directory, subdirs, files in os.walk(crate):
        subdirs[:] = [d for d in subdirs if d not in {"tests", "examples", "benches"}]
        for filename in files:
            if DOCUMENT.fullmatch(filename):
                path = Path(directory) / filename
                texts[path.relative_to(crate).as_posix()] = path.read_text(encoding="utf-8-sig")
    if not any(re.match(r"(?:licen[cs]e|unlicense|copying)", n, re.I) for n in texts):
        texts["Supplementary notice"] = supplement(crate)
    return texts


def lua_notice(crate):
    # mlua uses vendored Lua 5.4. The top-level lua-src LICENSE also covers
    # older releases and has a different copyright date from this header.
    headers = list(crate.glob("lua-5.4.*/lua.h"))
    if len(headers) != 1:
        raise SystemExit(f"Expected one Lua 5.4 header in {crate.name}")
    header = headers[0]
    notice = re.search(
        r"/\*+\n\* Copyright [^\n]*Lua\.org, PUC-Rio\..*?\*/",
        header.read_text(encoding="utf-8"),
        re.DOTALL,
    )
    if not notice or "Permission is hereby granted" not in notice[0]:
        raise SystemExit(f"Missing Lua license in {header}")
    return header.relative_to(crate).as_posix(), notice[0]


def main():
    packages = dependencies()
    if not packages:
        raise SystemExit("No Rust dependencies found")
    index = [
        "vcat — Third-party Rust dependencies",
        "Normal and build dependencies for this platform. Numbers in brackets\n"
        "refer to the license and notice texts below. Identical texts appear once.",
    ]
    terms = {}
    for name, version, license_id, repository in packages:
        matches = list(REGISTRY.glob(f"index.crates.io-*/{name}-{version}"))
        if len(matches) != 1:
            raise SystemExit(f"Expected one registry source for {name} {version}, found {len(matches)}")
        crate = matches[0]
        docs = documents(crate)
        if name == "lua-src":
            label, notice = lua_notice(crate)
            docs[label] = notice

        entry = [f"{name} {version}    {license_id}", f"  https://crates.io/crates/{name}/{version}"]
        if repository:
            entry.append(f"  {repository}")
        for label, text in sorted(docs.items()):
            if not text.strip():
                raise SystemExit(f"Empty document in {crate.name} ({label})")
            number = terms.setdefault(text.rstrip(), len(terms) + 1)
            entry.append(f"  [{number}] {label}")
        index.append("\n".join(entry))

    index.append("License and notice texts")
    index.extend(f"--- [{number}] ---\n\n{text}" for text, number in terms.items())
    output = ROOT / "target/notices/Rust.txt"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(("\n\n".join(index) + "\n").encode("utf-8"))
    print(f"Wrote target/notices/Rust.txt ({len(packages)} crates, {len(terms)} documents)")


if __name__ == "__main__":
    main()
