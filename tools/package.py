"""Builds DeskLeash and packs the files for a release into dist/.

Usage: python tools/package.py                 (everything for a release)
       python tools/package.py --plugin EXE    (a Claude plugin that runs EXE)

dist/DeskLeash.mcpb           one-file install for the Claude desktop app
dist/deskleash-skill.zip      optional skill with longer advice for Claude
dist/SHA256SUMS.txt           checksums of both
Python 3.11+, no packages needed.
"""
import argparse, hashlib, json, pathlib, struct, subprocess, tomllib, zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
DIST = ROOT / "dist"
TARGET = "x86_64-pc-windows-msvc"
PROGRAMS = ["deskleash.exe", "deskleash-panel.exe"]
SKILL = ROOT / "plugin" / "skills" / "deskleash-operator" / "SKILL.md"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]


def cargo(*args):
    return subprocess.run(["cargo", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout


def notices():
    """License texts of every library that ends up in the programs."""
    data = json.loads(cargo("metadata", "--format-version=1", "--locked", "--filter-platform", TARGET))
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    found, todo = set(), list(data["workspace_members"])
    while todo:
        name = todo.pop()
        if name in found:
            continue
        found.add(name)
        todo += [d["pkg"] for d in nodes[name]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    out = ["DeskLeash includes these open source libraries.\n"]
    for p in sorted(data["packages"], key=lambda p: (p["name"], p["version"])):
        if p["id"] not in found or p["id"] in data["workspace_members"]:
            continue
        out.append(f"{'=' * 72}\n{p['name']} {p['version']}\nLicense: {p['license'] or 'see below'}\n{p['repository'] or ''}\n")
        folder = pathlib.Path(p["manifest_path"]).parent
        texts = [f for f in sorted(folder.iterdir()) if f.is_file()
                 and f.name.lower().startswith(("license", "licence", "copying", "notice", "copyright"))]
        for f in texts:
            out.append(f"--- {f.name}\n{f.read_text('utf-8', 'replace').strip()}\n")
        if not texts:
            out.append("The package has no license file. The license named above applies.\n")
    return "\n".join(out)


def icon():
    """The only picture inside icon.ico is a PNG file."""
    ico = (ROOT / "panel" / "icons" / "icon.ico").read_bytes()
    size, start = struct.unpack("<II", ico[14:22])
    return ico[start:start + size]


def pack(name, files):
    path = DIST / name
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for inside, content in files.items():
            z.writestr(inside, content)
    print(f"{path.relative_to(ROOT)}  {path.stat().st_size / 1e6:.1f} MB")
    return path


def main():
    args = argparse.ArgumentParser()
    args.add_argument("--plugin", metavar="EXE", help="full path of an installed deskleash.exe")
    args = args.parse_args()
    DIST.mkdir(exist_ok=True)
    if args.plugin:
        files = {f.relative_to(ROOT / "plugin").as_posix(): f.read_bytes()
                 for f in (ROOT / "plugin").rglob("*") if f.is_file()}
        server = {"deskleash": {"command": args.plugin, "args": ["mcp"]}}
        files[".mcp.json"] = json.dumps({"mcpServers": server}, indent=2)
        pack("DeskLeash-plugin.zip", files)
        return
    cargo("build", "--release", "--workspace", "--locked")
    manifest = json.loads((ROOT / "package" / "manifest.json").read_text("utf-8"))
    manifest["version"] = VERSION
    files = {
        "manifest.json": json.dumps(manifest, indent=2),
        "icon.png": icon(),
        "LICENSE": (ROOT / "LICENSE").read_bytes(),
        "THIRD-PARTY-NOTICES.txt": notices(),
    }
    for name in PROGRAMS:
        files[f"server/{name}"] = (ROOT / "target" / "release" / name).read_bytes()
    made = [pack("DeskLeash.mcpb", files), pack("deskleash-skill.zip", {"deskleash-operator/SKILL.md": SKILL.read_bytes()})]
    sums = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in made]
    (DIST / "SHA256SUMS.txt").write_text("".join(sums), "utf-8", newline="\n")


main()
