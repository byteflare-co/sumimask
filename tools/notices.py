"""Collect the license files and exact source references for release artifacts."""

import json
import subprocess
from pathlib import Path


def main():
    data = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--all-features", "--format-version=1"]
    )
    deps = [p for p in json.loads(data)["packages"] if p["source"]]
    roots = {p["name"]: Path(p["manifest_path"]).parent for p in deps}
    # Some workspace members omit the full license text from their .crate.
    fallback = {
        "selectors": roots["cssparser"] / "LICENSE",
        **{
            n: roots["serde"] / "LICENSE-APACHE"
            for n in ("fxhash", "mac", "match_token", "r-efi")
        },
    }
    sections = [
        "Sumimask uses the following unmodified Rust packages. Their source is available at the links below."
    ]
    for package in sorted(deps, key=lambda p: (p["name"], p["version"])):
        name, version = package["name"], package["version"]
        root = Path(package["manifest_path"]).parent
        files = [
            f
            for f in root.iterdir()
            if f.is_file()
            and f.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "UNLICENSE"))
        ]
        files.extend(f for f in (root / "LICENSES").glob("*") if f.is_file())
        if not files:
            files.append(fallback[name])
        sections.append(
            f"{name} {version} ({package['license']})\n"
            f"https://crates.io/crates/{name}/{version}\n"
            + "\n".join(f.read_text(encoding="utf-8") for f in sorted(files))
        )
    Path("python/sumimask/THIRD_PARTY.txt").write_text(
        "\n\n".join(sections), encoding="utf-8"
    )
    print(f"Collected notices for {len(deps)} packages.")


if __name__ == "__main__":
    main()
