import hashlib
import json
import re
import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
CARGO_TOML = ROOT / "Cargo.toml"
INSTALLER = ROOT / "dist" / "output" / "Zap-Setup.exe"
PORTABLE = INSTALLER.with_name("Zap-Portable.zip")
INSTALL_SCRIPT = ROOT / "dist" / "install.ps1"
WINGET_MANIFEST = ROOT / "dist" / "winget" / "adxptived.Zap.yaml"
SCOOP_MANIFEST = ROOT / "dist" / "scoop" / "zap.json"


def run(command):
    subprocess.run(command, cwd=ROOT, check=True)


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest().upper()


def read_package_version():
    text = CARGO_TOML.read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, flags=re.MULTILINE)
    if not match:
        raise ValueError(f"Could not find package version in {CARGO_TOML}")
    return match.group(1)


def update_install_hash(expected_hash):
    text = INSTALL_SCRIPT.read_text(encoding="utf-8")
    text, count = re.subn(
        r'\$expectedHash = "[^"]+?"',
        f'$expectedHash = "{expected_hash}"',
        text,
        count=1,
    )
    if not count:
        raise ValueError("Missing installer checksum assignment")
    INSTALL_SCRIPT.write_text(text, encoding="utf-8")


def update_winget_manifest(version, installer_hash):
    if not WINGET_MANIFEST.is_file():
        return False
    text = WINGET_MANIFEST.read_text(encoding="utf-8")
    text, v_count = re.subn(
        r"^PackageVersion:\s*.+$",
        f"PackageVersion: {version}",
        text,
        count=1,
        flags=re.MULTILINE,
    )
    text, u_count = re.subn(
        r"^(\s*InstallerUrl:\s*https://github\.com/adxptived/zap/releases/download/)v[^/]+(/Zap-Setup\.exe)$",
        rf"\g<1>v{version}\g<2>",
        text,
        count=1,
        flags=re.MULTILINE,
    )
    text, h_count = re.subn(
        r"^(\s*InstallerSha256:\s*)[A-Fa-f0-9]+$",
        rf"\g<1>{installer_hash}",
        text,
        count=1,
        flags=re.MULTILINE,
    )
    if not (v_count and u_count and h_count):
        raise ValueError(f"Unexpected WinGet manifest structure in {WINGET_MANIFEST}")
    WINGET_MANIFEST.write_text(text, encoding="utf-8")
    return True


def update_scoop_manifest(version, portable_hash):
    if not SCOOP_MANIFEST.is_file():
        return False
    manifest = json.loads(SCOOP_MANIFEST.read_text(encoding="utf-8"))
    manifest["version"] = version
    arch = manifest["architecture"]["64bit"]
    arch["url"] = f"https://github.com/adxptived/zap/releases/download/v{version}/Zap-Portable.zip"
    arch["hash"] = portable_hash.lower()
    SCOOP_MANIFEST.write_text(json.dumps(manifest, indent=4) + "\n", encoding="utf-8")
    return True


def main():
    run(
        [
            "powershell.exe",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            str(ROOT / "scripts" / "rebuild.ps1"),
            "-Full",
        ]
    )

    hashes = {}
    for artifact in (INSTALLER, PORTABLE):
        if not artifact.is_file() or not artifact.stat().st_size:
            raise ValueError(f"Missing or empty artifact: {artifact}")
        hashes[artifact] = sha256(artifact)
    expected = [f"{digest}  {path.name}" for path, digest in hashes.items()]
    if INSTALLER.with_name("SHA256SUMS").read_text(encoding="ascii").splitlines() != expected:
        raise ValueError("Release checksum mismatch")
    version = read_package_version()
    update_install_hash(hashes[INSTALLER])
    updated = [INSTALL_SCRIPT]
    if update_winget_manifest(version, hashes[INSTALLER]):
        updated.append(WINGET_MANIFEST)
    if update_scoop_manifest(version, hashes[PORTABLE]):
        updated.append(SCOOP_MANIFEST)
    print(*expected, sep="\n")
    for path in updated:
        print(f"Updated: {path}")


if __name__ == "__main__":
    main()
