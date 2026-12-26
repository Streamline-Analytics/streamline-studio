"""Verify release inputs and all native packages before publishing (Python 3.11+)."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tarfile
import tomllib
from xml.etree import ElementTree
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
EXT = ROOT / "vscode-extension"
ARCHES = ("arm64", "x64")
SYSTEMS = ("darwin", "linux", "win32")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def read_toml(path):
    return tomllib.loads(path.read_text(encoding="utf-8"))


def check_sources():
    version = read_json(ROOT / "package.json")["version"]
    versions = {"tauri": read_json(ROOT / "src-tauri/tauri.conf.json")["version"]}
    for directory in (ROOT, EXT):
        lock = read_json(directory / "package-lock.json")
        versions[directory / "package.json"] = read_json(directory / "package.json")["version"]
        versions[directory / "package-lock.json"] = lock["version"]
        versions[directory / "package-lock.json#root"] = lock["packages"][""]["version"]
    locked = {p["name"]: p["version"] for p in read_toml(ROOT / "Cargo.lock")["package"]
              if "source" not in p}
    for member in read_toml(ROOT / "Cargo.toml")["workspace"]["members"]:
        package = read_toml(ROOT / member / "Cargo.toml")["package"]
        versions[member] = package["version"]
        versions[f'Cargo.lock#{member}'] = locked[package["name"]]
    ref = os.environ.get("GITHUB_REF", "")
    if ref.startswith("refs/tags/"):
        require(ref == f"refs/tags/v{version}", f"Tag {ref} does not match v{version}")
    for path, found in versions.items():
        require(found == version, f"{path} has {found}, expected {version}")
    for directory in (EXT, ROOT):
        changelog = (directory / "CHANGELOG.md").read_text(encoding="utf-8")
        sections = re.split(r"^## ", changelog, flags=re.MULTILINE)
        require(len(sections) > 1 and sections[1].startswith(version + "\n"),
                f"Missing latest changelog entry for {version} in {directory}")
        notes = sections[1].partition("\n")[2].strip()
        require(notes, f"Empty changelog entry in {directory}")
    print(f"Verified manifests, locks and changelogs for v{version}")
    return version, notes


def check_binary(binary, system, arch):
    if system == "win32":
        pe_offset = struct.unpack_from("<I", binary, 60)[0]
        machine = {"arm64": 0xAA64, "x64": 0x8664}[arch]
        valid = binary.startswith(b"MZ") and binary[pe_offset:pe_offset+6] == struct.pack("<4sH", b"PE\0\0", machine)
    elif system == "darwin":
        cpu = {"arm64": 0x0100000C, "x64": 0x01000007}[arch]
        valid = binary.startswith(struct.pack("<II", 0xFEEDFACF, cpu))
    else:
        machine = {"arm64": 183, "x64": 62}[arch]
        valid = binary.startswith(b"\x7fELF\x02\x01") and struct.unpack_from("<H", binary, 18)[0] == machine
    require(valid, f"Incorrect binary format for {system}-{arch}")


def check_extension(directory, system, arch):
    target = f"{system}-{arch}"
    manifest = read_json(EXT / "package.json")
    with ZipFile(directory / f"streamline-studio-{target}.vsix") as package:
        identity = ElementTree.fromstring(package.read("extension.vsixmanifest")).find(".//{*}Identity")
        require(identity is not None and identity.get("TargetPlatform") == target and
                identity.get("Id") == manifest["name"] and identity.get("Publisher") == manifest["publisher"]
                and identity.get("Version") == manifest["version"], f"Wrong VSIX identity for {target}")
        require(json.loads(package.read("extension/package.json")) == manifest, f"Stale manifest for {target}")
        for filename in ("README.md", "CHANGELOG.md"):
            packaged = package.read("extension/" + filename.lower()).decode("utf-8")
            require(packaged.splitlines() == (EXT / filename).read_text(encoding="utf-8").splitlines(),
                    f"Stale {filename} for {target}")
        scripts = {name: hashlib.sha256(package.read(name).replace(b"\r\n", b"\n")).digest()
                   for name in package.namelist() if name.startswith("extension/dist/") and name.endswith(".js")}
        for src in (EXT / "src").glob("*"):
            if src.suffix in (".ts", ".js") and not src.name.endswith(".d.ts"):
                require(f"extension/dist/{src.stem}.js" in scripts, f"Missing {src.stem}.js for {target}")
        executable = "streamline.exe" if system == "win32" else "streamline"
        binary = package.read(f"extension/bin/{executable}")
        check_binary(binary, system, arch)
    if system == "win32":
        with ZipFile(directory / f"Streamline-Studio-windows-{arch}-portable.zip") as portable:
            require("portable.txt" in portable.namelist(), f"Missing portable marker for {target}")
            check_binary(portable.read("Streamline Studio.exe"), system, arch)
            same = portable.read(executable) == binary
    else:
        os_name = "macos" if system == "darwin" else system
        with tarfile.open(directory / f"streamline-cli-{os_name}-{arch}.tar.gz") as cli:
            entry = cli.getmember(executable)
            require(entry.isfile() and entry.mode & 0o111, f"CLI is not executable for {target}")
            same = cli.extractfile(entry).read() == binary
    require(same, f"VSIX sidecar differs from the CLI for {target}")
    print(f"Verified {target} extension, listing and native CLI")
    return scripts


def linux_payloads(version, arch):
    cpu = "amd64" if arch == "x64" else "arm64"
    names = {f"Streamline.Studio_{version}_{cpu}.deb", f"streamline-cli-linux-{arch}.tar.gz",
             f"streamline-studio-linux-{arch}.vsix"}
    if arch == "x64":
        names.add(f"Streamline.Studio_{version}_amd64.AppImage")
    return names


def check_windows_installers(directory, version):
    """Require each installer to contain the same desktop EXE as its portable ZIP."""
    seven_zip = shutil.which("7z") or shutil.which("7zz")
    require(seven_zip, "Install 7-Zip to verify the Windows installer payloads")
    for arch in ARCHES:
        with ZipFile(directory / f"Streamline-Studio-windows-{arch}-portable.zip") as portable:
            with portable.open("Streamline Studio.exe") as exe:
                expected = hashlib.file_digest(exe, "sha256").digest()
        installers = {f"Streamline.Studio_{version}_{arch}-setup.exe": "streamline-studio.exe"}
        if arch == "x64":
            # WiX stores the main executable under its File table identifier in the cabinet.
            installers[f"Streamline.Studio_{version}_x64_en-US.msi"] = "Path"
        for name, member in installers.items():
            with subprocess.Popen([seven_zip, "x", "-bd", "-so", str(directory / name), member],
                                  stdout=subprocess.PIPE) as extraction:
                actual = hashlib.file_digest(extraction.stdout, "sha256").digest()
                require(extraction.wait() == 0 and actual == expected,
                        f"Desktop executable in {name} differs from the portable build")
            print(f"Verified embedded desktop in {name}")


def check_packages(incoming, output, version):
    expected = {f"Streamline.Studio_{version}_universal.dmg", f"Streamline.Studio_{version}_x64_en-US.msi"}
    linux = set()
    for arch in ARCHES:
        expected.update({f"Streamline.Studio_{version}_{arch}-setup.exe",
                         f"Streamline-Studio-windows-{arch}-portable.zip", f"streamline-cli-macos-{arch}.tar.gz",
                         f"streamline-studio-darwin-{arch}.vsix", f"streamline-studio-win32-{arch}.vsix"})
        linux.update(linux_payloads(version, arch))
        linux.add(f"SHA256SUMS-linux-{arch}.txt")
    expected.update(linux)
    optional = {name + ".asc" for name in linux}
    output.mkdir()
    for source in incoming.rglob("*"):
        if source.is_dir():
            continue
        name = source.name.replace(" ", ".")
        require(name in expected or name in optional, f"Unexpected release file {name}")
        require(not (output / name).exists() and source.stat().st_size > 0, f"Duplicate or empty {name}")
        shutil.copyfile(source, output / name)
    missing = expected - {p.name for p in output.iterdir()}
    require(not missing, f"Missing release assets: {missing}")
    for arch in ARCHES:
        sums = (output / f"SHA256SUMS-linux-{arch}.txt").read_text().splitlines()
        remaining = linux_payloads(version, arch)
        for line in sums:
            digest, name = line.split()
            require(name in remaining, f"Unexpected checksum entry {name}")
            remaining.remove(name)
            with (output / name).open("rb") as asset:
                require(hashlib.file_digest(asset, "sha256").hexdigest() == digest, f"Checksum mismatch for {name}")
        require(not remaining, f"Missing Linux checksums: {remaining}")
    baseline = None
    for system in SYSTEMS:
        for arch in ARCHES:
            scripts = check_extension(output, system, arch)
            if baseline is None:
                baseline = scripts
            require(scripts == baseline, f"Extension JavaScript differs on {system}-{arch}")
    print(f"Verified all {len(expected)} release assets and cross-platform extension parity")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--packages", type=Path, help="Assemble and verify downloaded packages in release-dist/")
    parser.add_argument("--check-windows-installers", action="store_true",
                        help="Use 7-Zip to compare Windows installer contents with the portable desktops")
    args = parser.parse_args()
    if args.check_windows_installers and not args.packages:
        parser.error("--check-windows-installers requires --packages")
    release_version, release_notes = check_sources()
    if args.packages:
        check_packages(args.packages, Path("release-dist"), release_version)
        if args.check_windows_installers:
            check_windows_installers(Path("release-dist"), release_version)
        Path("release-notes.md").write_text(release_notes + "\n", encoding="utf-8")
