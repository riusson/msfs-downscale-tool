"""Build the offline notices embedded by package-windows.ps1 -Gui (Python 3)."""

import hashlib
import json
import re
import subprocess
from collections import defaultdict
from html.parser import HTMLParser
from pathlib import Path
from tempfile import NamedTemporaryFile


ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / "target/windows-notices"
TARGET = "x86_64-pc-windows-msvc"
FEATURES = ["--locked", "--features", "gui,bundled-texconv"]
SEPARATOR = "\x1e"
REVIEWED_FEATURES = "eb18cb6eadcaa950993f612b8396f24e55e1b933c30f4bff227a28fc9a0aef47"


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8").strip()


def text(path):
    value = path.read_text(encoding="utf-8-sig").strip()
    if not value or SEPARATOR in value:
        raise ValueError(f"Invalid notice: {path.name}")
    return value


class RustCopyright(HTMLParser):
    """Keep the text of rustc's standard library report, including closed <details>."""

    def __init__(self):
        super().__init__()
        self.parts = []

    def handle_data(self, data):
        self.parts.append(data)

    def handle_starttag(self, tag, attrs):
        if tag in ("p", "h2", "h3", "li", "pre", "summary", "br"):
            self.parts.append("\n")


def generate():
    metadata = json.loads(output("cargo", "metadata", *FEATURES, "--format-version", "1",
                                 "--filter-platform", TARGET))
    sources = {(p["name"], p["version"]): Path(p["manifest_path"]).parent
               for p in metadata["packages"] if p["source"] == "registry+https://github.com/rust-lang/crates.io-index"}
    tree = output("cargo", "tree", *FEATURES, "--target", TARGET, "--edges", "normal,build",
                  "--prefix", "none", "--format", "{p}|{f}")
    rows = {line.removesuffix(" (*)") for line in tree.splitlines()
            if not line.startswith("msfs-downscale ")}
    packages = set()
    for row in rows:
        name, version, *_ = row.partition("|")[0].split()
        packages.add((name, version.removeprefix("v")))

    manifest = {}
    for row in text(ROOT / "scripts/windows-notices.tsv").splitlines():
        if row and not row.startswith("#"):
            name, version, *files = row.split()
            if not files or (name, version) in manifest:
                raise ValueError(f"Invalid notice manifest row: {row}")
            manifest[name, version] = files
    if packages != manifest.keys():
        raise ValueError(f"Review Windows dependency notices: {sorted(packages ^ manifest.keys())}")
    digest = hashlib.sha256("\n".join(sorted(rows)).encode()).hexdigest()
    if digest != REVIEWED_FEATURES:
        raise ValueError(f"Review Windows dependency features before updating digest to {digest}")

    rust = output("rustc", "--version")
    if rust.split()[1] != "1.100.1":
        raise ValueError(f"Review standard library notices for {rust}; expected 1.100.1")
    docs = Path(output("rustc", "--print", "sysroot")) / "share/doc/rust"
    shared = {name: CACHE / name for name in ("egui-mit", "accesskit-mit", "chromium", "profiling-mit", "lyon-mit")}
    shared["apache"] = docs / "licenses/Apache-2.0.txt"
    shared["boost"] = sources["error-code", "3.4.0"] / "LICENSE"
    groups = defaultdict(list)

    def add(title, body):
        if not body.strip() or SEPARATOR in body:
            raise ValueError(f"Invalid notice for {title}")
        groups[body.strip()].append(title)

    add("Microsoft DirectXTex may2026 (texconv)", text(ROOT / "target/directxtex-may2026/LICENSE"))
    add("Microsoft Visual C++ Runtime (x64)", "Copyright Microsoft Corporation. "
        "Distributed under the Microsoft Visual Studio licence terms.\n\n"
        "The app does not install a system runtime. Only when conversion is needed, it extracts "
        "texconv.exe, vcruntime140.dll, vcruntime140_1.dll, msvcp140.dll and vcomp140.dll "
        "to a temporary private folder under Local AppData (or the local user profile). "
        "It checks the files before running the converter and removes the folder when the job "
        "ends. A cleanup error identifies the remaining folder.\n\n"
        "https://visualstudio.microsoft.com/license-terms/")
    fonts = sources["epaint_default_fonts", "0.33.3"] / "fonts"
    for name, file, credit in [
        ("Hack Regular", "Hack-Regular.txt", ""),
        ("Noto Emoji Regular", "OFL.txt", "Copyright 2013 Google Inc. All Rights Reserved."),
        ("Ubuntu Light", "UFL.txt", "Copyright 2011 Canonical Ltd."),
        ("emoji-icon-font", "emoji-icon-font-mit-license.txt", ""),
    ]:
        add(f"{name} (epaint_default_fonts 0.33.3)", credit + "\n\n" + text(fonts / file))

    for key, files in manifest.items():
        if key not in sources:
            raise ValueError(f"Review source for {key}; expected the locked crates.io package")
        for file in files:
            path = shared[file[1:]] if file.startswith("@") else sources[key] / file
            add(f"{' '.join(key)} ({file.lstrip('@')})", text(path))

    raster = text(sources["ab_glyph_rasterizer", "0.1.10"] / "src/raster.rs")
    add("ab_glyph_rasterizer 0.1.10 — rasterizer credits", raster.split("\n#[", 1)[0])
    # These source headers accompany licences that live outside the published crate.
    for name, version in sorted(packages):
        if name.startswith("accesskit") or name in ("gl_generator", "khronos_api"):
            credits = set()
            for path in sources[name, version].rglob("*.rs"):
                credits.update(re.findall(r"^// (Copyright [^\n]+)", text(path), re.MULTILINE))
            add(f"{name} {version} — source credits", "\n".join(sorted(credits)))
    registry = sources["khronos_api", "3.1.0"]
    egl = text(registry / "api_egl/api/egl.xml").split("<!--", 1)[1].split("-->", 1)[0]
    add("Khronos EGL registry (khronos_api 3.1.0)", egl)
    add("Khronos WGL and GL registries (khronos_api 3.1.0)",
        "Copyright (c) 2013-2018 The Khronos Group Inc.\n\n" + text(shared["apache"]))

    # Split the upstream report at its dependency headings so each entry is readable.
    report = text(docs / "COPYRIGHT-library.html")
    for section in re.split(r"(?=<h3>)", report):
        parser = RustCopyright()
        parser.feed(section)
        parser.close()
        heading = re.match(r"<h3>([^<]+)</h3>", section)
        title = heading[1] if heading else "copyrights"
        add(f"Rust standard library 1.100.1 — {title}", re.sub(r"\n[ \t]*\n(?:[ \t]*\n)+", "\n\n",
                                                               "".join(parser.parts)))
    for name in ("MIT", "Apache-2.0", "LLVM-exception", "NCSA", "Unicode-3.0"):
        add(f"Rust standard library 1.100.1 — {name}", text(docs / f"licenses/{name}.txt"))

    sections = []
    for body, titles in groups.items():
        title = titles[0]
        if len(titles) > 1:
            title += f" and {len(titles) - 1} others"
            body = "Shared by:\n" + "\n".join(titles) + "\n\n" + body
        sections.append(title + "\n" + body)
    return SEPARATOR.join(sections)


if __name__ == "__main__":
    document = generate()
    with NamedTemporaryFile(dir=CACHE, delete=False) as tmp:
        tmp.write(document.encode("utf-8"))
    Path(tmp.name).replace(CACHE / "THIRD-PARTY-NOTICES.txt")
