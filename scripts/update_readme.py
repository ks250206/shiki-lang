"""Render the capability table from the same manifest as shiki doctor."""
import json
from pathlib import Path

root = Path(__file__).resolve().parents[1]
manifest = json.loads((root / "capabilities.json").read_text(encoding="utf-8"))
rows = ["| Feature | Status | Supported subset |", "| --- | --- | --- |"]
for feature, status, detail in manifest["features"]:
    rows.append(f"| {feature} | {status} | {detail} |")

readme = root / "README.md"
start = "<!-- capabilities:start -->"
end = "<!-- capabilities:end -->"
before, rest = readme.read_text(encoding="utf-8").split(start)
_, after = rest.split(end)
readme.write_text(before + start + "\n" + "\n".join(rows) + "\n" + end + after, encoding="utf-8")
