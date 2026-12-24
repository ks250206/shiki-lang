# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow>=11", "pypdf>=5"]
# ///
"""Run the print and standalone tests with an embedded Stage 2 CLI (ADR 0346)."""

import argparse
import base64
import io
import os
import re
import struct
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageChops, ImageStat
from pypdf import PdfReader

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "tests/plot-scene"


def check_vectors(out):
    svg = ET.parse(out / "wide.svg").getroot()
    assert svg.get("width") == "183.000mm" and svg.get("height") == "88.000mm"
    assert svg.find(".//{*}clipPath") is not None and svg.find("{*}text") is not None
    tiles = []
    for element in svg.iterfind(".//{*}image"):
        data = base64.b64decode(element.attrib["href"].split(",", 1)[1], validate=True)
        with Image.open(io.BytesIO(data)) as tile:
            tiles.append(tile.tobytes())
    assert len(tiles) == 2 and tiles[1] == bytes([255, 0, 0, 127, 127, 255])

    pdf = out / "wide.pdf"
    raw = pdf.read_bytes()
    assert raw.startswith(b"%PDF-1.4")
    xref = int(raw.split(b"startxref\n")[-1].splitlines()[0])
    assert raw[xref:].startswith(b"xref\n")
    reader = PdfReader(pdf, strict=True)
    assert len(reader.pages) == 1
    page = reader.pages[0]
    assert abs(float(page.mediabox.width) - 183 * 72 / 25.4) < 0.001
    assert abs(float(page.mediabox.height) - 88 * 72 / 25.4) < 0.001
    assert "Fit" in page.extract_text() and b" re W n" in page.get_contents().get_data()
    fonts = page["/Resources"]["/Font"]
    assert len(fonts) == 2
    for face in fonts.values():
        face = face.get_object()
        assert re.match(r"^/[A-Z]{6}\+", face["/BaseFont"])
        assert face["/ToUnicode"].get_data().count(b"beginbfchar") > 0
        cid = face["/DescendantFonts"][0].get_object()
        ids = cid["/W"][::2]
        assert cid["/Subtype"] == "/CIDFontType2" and len(set(ids)) == len(ids)
        font = cid["/FontDescriptor"]["/FontFile2"]
        program = font.get_data()
        assert len(program) < 16000
        assert (
            sum(word[0] for word in struct.iter_unpack(">I", program)) % 2**32
            == 0xB1B0AFBA
        )
        assert font.get_data()[:4] == b"\0\1\0\0" and font["/Length1"] == len(
            font.get_data()
        )
    pictures = page["/Resources"]["/XObject"]
    assert len(pictures) == len(tiles)
    for i, pixels in enumerate(tiles):
        obj = pictures[f"/Im{i}"]
        assert obj["/Filter"] == "/FlateDecode" and obj.get_data() == pixels

    eps = (out / "wide.eps").read_text("ascii")
    assert eps.startswith("%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 519 250\n")
    assert "%%HiResBoundingBox: 0 0 518.7402 249.4488" in eps
    assert "%%LanguageLevel: 2" in eps and eps.endswith("showpage\n%%EOF\n")
    assert max(map(len, eps.splitlines())) <= 255
    assert " rectclip" in eps and eps.count(" m\n") > 50
    assert eps.count("gsave") == eps.count("grestore")
    images = re.findall(r"colorimage\n([0-9a-fA-F\s]+)\ngrestore", eps)
    assert [bytes.fromhex(data) for data in images] == tiles


def check_rasters(out):
    with Image.open(out / "wide.png") as png:
        png.load()
        assert png.size == (4323, 2079)  # 541 MCUs across, both edges padded
        assert all(abs(v - 600) < 0.1 for v in png.info["dpi"])
        assert png.getpixel((60, 35)) == (255, 0, 0)
        with Image.open(out / "wide.tiff") as tif:
            tif.load()
            assert tif.size == png.size and tif.info["dpi"] == (600, 600)
            assert len(tif.tag_v2[273]) == len(tif.tag_v2[279]) > 1
            assert ImageChops.difference(png, tif).getbbox() is None
        with Image.open(out / "wide.jpg") as jpg:
            jpg.load()
            assert jpg.size == png.size and jpg.info["dpi"] == (600, 600)
            assert max(ImageStat.Stat(ImageChops.difference(png, jpg)).mean) < 2
    with Image.open(out / "prime.jpg") as prime:
        prime.load()
        assert prime.size == (17, 13) and prime.info["dpi"] == (300, 300)
        assert (
            max(abs(a - b) for a, b in zip(prime.getpixel((16, 12)), (240, 240, 80)))
            < 12
        )
    with Image.open(out / "wide.bmp") as bmp:
        bmp.load()
        assert bmp.size == (519, 249) and all(
            abs(v - 72) < 0.1 for v in bmp.info["dpi"]
        )


def check_package(shiki, work):
    sources = ROOT / "crates/shiki-syntax/std/plot/export"
    samples = []
    for weight in ("regular", "bold"):
        data = (sources / f"{weight}.shiki").read_bytes()
        samples.extend(re.findall(rb'"([A-Za-z0-9+/]{100})', data))
    assert len(samples) == 4
    for target in ("native", "wasm-gc"):
        binary = work / target
        shiki(
            "build",
            FIXTURES / "lite-svg.shiki",
            "--no-cache",
            "--target",
            target,
            "-o",
            binary,
        )
        code = binary.read_bytes()
        assert code and not any(s in code for s in samples), target
    doc = shiki("doc", "std.plot.export")
    assert "pub fn pdf" in doc and doc == shiki(
        "doc", "std.plot.export", "--frontend", "stage0"
    )

    def smoke(job):
        front, target = job
        stdout = shiki(
            "run", FIXTURES / "portable.shiki", "--no-cache", "--target", target, *front
        )
        width, length, supported, marks = stdout.split()
        assert (
            width == "89"
            and int(length) > 1000
            and supported == "true"
            and int(marks) > 10
        )
        return stdout

    jobs = [
        (front, target)
        for front in ([], ["--frontend", "stage0"])
        for target in ("native", "js", "wasm-gc", "wasm")
    ]
    with ThreadPoolExecutor(max_workers=3) as pool:
        assert len(set(pool.map(smoke, jobs))) == 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    args = parser.parse_args()
    cli = args.cli.resolve()
    env = dict(os.environ, RUSTC="/nonexistent/rustc", CARGO="/nonexistent/cargo")
    for key in ("SHIKI_STAGE2_BIN", "SHIKI_FRONTEND"):
        env.pop(key, None)
    with tempfile.TemporaryDirectory() as name:
        work = Path(name)

        def shiki(*argv):
            return subprocess.check_output([cli, *argv], cwd=work, env=env, text=True)

        check_package(shiki, work)
        print("Both frontends, four targets and font isolation OK", flush=True)
        for name in ("greek", "fonts", "clip_rgba_cmyk", "bezier_patterns_gradients"):
            rows = [
                shiki("run", FIXTURES / f"{name}.shiki", "--no-cache", *extra)
                for extra in (
                    ["--target", "native"],
                    ["--target", "interpreter", "--frontend", "stage0"],
                )
            ]
            assert rows[0] == rows[1] and rows[0].endswith("ok\n")
        print("Greek, text metrics and font sets in PDF, EPS and PNG OK", flush=True)
        out = work / "out"
        out.mkdir()
        (work / "policy.json").write_text('{"create_root":"out"}')
        shiki(
            "run",
            FIXTURES / "print.shiki",
            "--target",
            "native",
            "--policy",
            "policy.json",
            "--no-cache",
        )
        check_vectors(out)
        check_rasters(out)
        print("SVG, PDF, EPS, 600 dpi PNG/TIFF/JPEG and 72 dpi BMP OK")


if __name__ == "__main__":
    main()
