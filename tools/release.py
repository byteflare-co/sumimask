"""Assemble a GitHub release directory from a single successful Checks run."""

import argparse
import hashlib
import json
import shutil
import tomllib
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]


def assemble(download: Path, output: Path) -> None:
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    if (
        version
        != tomllib.loads((ROOT / "pyproject.toml").read_text())["project"]["version"]
        or version
        != json.loads((ROOT / "typescript/package.json").read_text())["version"]
    ):
        raise ValueError("package versions disagree")
    patterns = [
        "sumimask-aarch64-apple-darwin.tar.gz",
        "sumimask-x86_64-unknown-linux-gnu.tar.gz",
        f"sumimask-{version}-cp311-abi3-macosx_*_arm64.whl",
        f"sumimask-{version}-cp311-abi3-linux_x86_64.whl",
        f"byteflare-co-sumimask-{version}.tgz",
    ]
    selected = []
    for pattern in patterns:
        matches = list(download.rglob(pattern))
        if len(matches) != 1 or matches[0].is_symlink() or not matches[0].is_file():
            raise ValueError(f"expected exactly one file matching {pattern}")
        selected.append(matches[0])

    output.mkdir(parents=True, exist_ok=False)
    for item in selected:
        shutil.copyfile(item, output / item.name)
    with ZipFile(
        output / f"sumimask-skill-{version}.zip", "x", ZIP_DEFLATED
    ) as archive:
        for name in ("SKILL.md", "agents/openai.yaml"):
            archive.write(ROOT / ".agents/skills/sumimask" / name, f"sumimask/{name}")
        archive.write(ROOT / "LICENSE", "sumimask/LICENSE")

    checksums = []
    for artifact in sorted(output.iterdir()):
        with artifact.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        checksums.append(f"{digest}  {artifact.name}\n")
    (output / "SHA256SUMS").write_text("".join(checksums), encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("download", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    assemble(args.download, args.output)
