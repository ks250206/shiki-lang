"""Render both support tables, preserving the public doctor row schema."""
import json
import re
import tomllib
from pathlib import Path

# Match the active labels independently of historical review URLs and milestones.
VERSION_LABELS = {
    "README.md": ["[Download **{}** and verify"],
    "README.ja.md": ["[{} のダウンロード"],
    "docs/src/content/docs/guide/rc.mdx": ["`{}` は Edition", "`shiki {}`"],
    "docs/src/content/docs/en/guide/rc.mdx": ["Download `{}`", "`shiki {}`"],
    "docs/src/content/docs/reference/compatibility.mdx": ["[`{}`](../../guide/rc/)"],
    "docs/src/content/docs/en/reference/compatibility.mdx": ["`shiki {}`"],
    "docs/src/content/docs/reference/status.mdx": ["マイルストーンは `{}`"],
    "docs/src/content/docs/en/reference/status.mdx": ["Current milestone: `{}`"],
    "docs/src/content/docs/reference/roadmap.md": ["description: {} 開発版"],
}


def check_versions(base):
    def read(name):
        return (base / name).read_text(encoding="utf-8")

    version = tomllib.loads(read("Cargo.toml"))["workspace"]["package"]["version"]
    if not re.fullmatch(r"0\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-dev)?", version):
        raise ValueError(f"Cargo.toml: expected 0.x.y or 0.x.y-dev, got {version}")
    if json.loads(read("capabilities.json"))["version"] != version:
        raise ValueError(f"capabilities.json: expected {version}")
    vscode_version = json.loads(read("editors/vscode/package.json")).get("version")
    if vscode_version != version:
        raise ValueError(f"editors/vscode/package.json: expected {version}, got {vscode_version!r}")
    # Standalone Stage 2 gets CARGO_PKG_VERSION through the compiler host.
    if tomllib.loads(read("crates/shiki-cli/Cargo.toml"))["package"]["version"] != {"workspace": True}:
        raise ValueError("crates/shiki-cli/Cargo.toml: inherit the workspace version")
    if r'Fs.read_text("\0version")' not in read("compiler/main.shiki"):
        raise ValueError("compiler/main.shiki: query the host for the version")
    host = read("crates/shiki-cli/src/compiler_host.rs")
    if not re.search(r'"\\0version"\s*=>\s*vec!\[env!\("CARGO_PKG_VERSION"\)', host):
        raise ValueError("crates/shiki-cli/src/compiler_host.rs: return CARGO_PKG_VERSION")
    for name, labels in VERSION_LABELS.items():
        source = read(name)
        for label in labels:
            if source.count(label.format(version)) != 1:
                raise ValueError(f"{name}: expected one {label.format(version)!r}")


root = Path(__file__).resolve().parents[1]
manifest = json.loads((root / "capabilities.json").read_text(encoding="utf-8"))
criteria = json.loads((root / "specification/support.json").read_text(encoding="utf-8"))
features = manifest["features"]
if len(features) != len(criteria) or {row[0] for row in features} != criteria.keys():
    raise ValueError("Each doctor feature must have exactly one support entry")


def render(path, japanese):
    header = ("機能 | 状態 | 対象範囲 | 検証内容または残る課題" if japanese else
              "Feature | Status | Scope | Evidence or remaining work")
    rows = [f"| {header} |", "| --- | --- | --- | --- |"]
    for name, status, scope in features:
        entry = criteria[name]
        if status not in {"planned", "experimental", "partial", "supported"}:
            raise ValueError(f"Unknown status for {name}")
        key = "verified" if status == "supported" else "remaining"
        link = "spec" if status == "planned" else "test"
        if set(entry) != {"ja", link, key} or not (root / entry[link]).is_file():
            raise ValueError(f"Missing evidence or inconsistent status for {name}")
        for pair in [entry["ja"], entry[key]]:
            if len(pair) != 2 or not all(isinstance(v, str) and v.strip() for v in pair):
                raise ValueError(f"Incomplete translation for {name}")
        title, detail = entry["ja"] if japanese else (name, scope)
        check = entry[key][int(japanese)]
        rows.append(f'| [{title}]({entry[link]}) | `{status}` | {detail} | {check} |')

    start = "<!-- capabilities:start -->"
    end = "<!-- capabilities:end -->"
    before, rest = path.read_text(encoding="utf-8").split(start)
    _, after = rest.split(end)
    path.write_text(before + start + "\n" + "\n".join(rows) + "\n" + end + after, encoding="utf-8")


if __name__ == "__main__":
    check_versions(root)
    render(root / "README.md", False)
    render(root / "README.ja.md", True)
