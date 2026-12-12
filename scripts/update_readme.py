"""Render both support tables, preserving the public doctor row schema."""
import json
from pathlib import Path

root = Path(__file__).resolve().parents[1]
manifest = json.loads((root / "capabilities.json").read_text(encoding="utf-8"))
criteria = json.loads((root / "specification/support.json").read_text(encoding="utf-8"))
features = manifest["features"]
if len(features) != len(criteria) or {row[0] for row in features} != criteria.keys():
    raise ValueError("Each doctor feature must have exactly one support entry")


def render(path, japanese):
    header = ("機能 | 状態 | 利用できる範囲 | 検証済みの内容" if japanese else
              "Feature | Status | Available scope | Verified behavior")
    if any(status == "partial" for _, status, _ in features):
        header += " / 残る課題" if japanese else " / remaining work"
    rows = [f"| {header} |", "| --- | --- | --- | --- |"]
    for name, status, scope in features:
        entry = criteria[name]
        key = {"partial": "remaining", "supported": "verified"}[status]
        if set(entry) != {"ja", "test", key} or not (root / entry["test"]).is_file():
            raise ValueError(f"Missing evidence or inconsistent status for {name}")
        for pair in [entry["ja"], entry[key]]:
            if len(pair) != 2 or not all(isinstance(v, str) and v.strip() for v in pair):
                raise ValueError(f"Incomplete translation for {name}")
        title, detail = entry["ja"] if japanese else (name, scope)
        check = entry[key][int(japanese)]
        rows.append(f'| [{title}]({entry["test"]}) | `{status}` | {detail} | {check} |')

    start = "<!-- capabilities:start -->"
    end = "<!-- capabilities:end -->"
    before, rest = path.read_text(encoding="utf-8").split(start)
    _, after = rest.split(end)
    path.write_text(before + start + "\n" + "\n".join(rows) + "\n" + end + after, encoding="utf-8")


render(root / "README.md", False)
render(root / "README.ja.md", True)
