import hashlib
import re
import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parent
INSTALLER = ROOT / "dist" / "output" / "Zap-Setup.exe"
PORTABLE = INSTALLER.with_name("Zap-Portable.zip")
INSTALL_SCRIPT = ROOT / "dist" / "install.ps1"


def run(command):
    subprocess.run(command, cwd=ROOT, check=True)


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest().upper()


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


def main():
    run(
        [
            "powershell.exe",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            str(ROOT / "rebuild.ps1"),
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
    update_install_hash(hashes[INSTALLER])
    print(*expected, sep="\n")
    print(f"Updated: {INSTALL_SCRIPT}")


if __name__ == "__main__":
    main()
