"""Create and verify a versioned, checksummed host CLI distribution."""
import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def package(binary, target, out):
    if not re.fullmatch(r"[a-z0-9_-]+", target):
        raise ValueError("invalid target label")
    executable = "blood-anything.exe" if "windows" in target else "blood-anything"
    binary = binary.resolve(strict=True)
    version = subprocess.check_output([str(binary), "--version"], text=True).strip()
    if version != f"blood-anything {VERSION}":
        raise RuntimeError(f"unexpected executable version: {version}")
    stem = f"blood-anything-v{VERSION}-{target}"
    out.mkdir(parents=True, exist_ok=True)
    archive = out / (stem + (".zip" if "windows" in target else ".tar.gz"))
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp) / stem
        directory.mkdir()
        shutil.copy2(binary, directory / executable)
        for name in ("README.md", "LICENSE", "CHANGELOG.md"):
            shutil.copy2(ROOT / name, directory / name)
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
                for path in sorted(directory.iterdir()):
                    z.write(path, f"{stem}/{path.name}")
        else:
            with tarfile.open(archive, "w:gz") as tar:
                tar.add(directory, arcname=stem)
        # Extract our own archive to verify it is runnable and complete.
        extracted = Path(tmp) / "extracted"
        extracted.mkdir()
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as z:
                z.extractall(extracted)
        else:
            with tarfile.open(archive) as tar:
                tar.extractall(extracted, filter="data")
        installed = extracted / stem / executable
        if sha256(installed) != sha256(binary):
            raise RuntimeError("packaged executable checksum mismatch")
        subprocess.run([str(installed), "--version"], check=True)
        subprocess.run([str(installed), "--help"], check=True, stdout=subprocess.DEVNULL)
        for name in ("README.md", "LICENSE", "CHANGELOG.md"):
            if sha256(extracted / stem / name) != sha256(ROOT / name):
                raise RuntimeError(f"packaged {name} differs")
    checksum = archive.with_name(archive.name + ".sha256")
    checksum.write_text(f"{sha256(archive)}  {archive.name}\n", encoding="ascii")
    print(f"Verified {archive} and {checksum}")
    return archive


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--out", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    package(args.binary, args.target, args.out)
