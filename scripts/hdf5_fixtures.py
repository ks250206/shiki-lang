"""Regenerate the HDF5 fixtures of ADR 0379 with h5py. Only needed to refresh
the committed files; tests never run Python. The committed files were written
by h5py 3.16.0 (HDF5 2.0.0) and numpy 2.5.5.

    uv run --with h5py==3.16.0 --with numpy==2.5.5 python scripts/hdf5_fixtures.py [directory]

`expected.json` holds what h5py reads back from each file: for every dataset
its shape, type and values, and for every attribute its values. The tests
compare the reader with it.
"""
import json
import sys
from pathlib import Path

import h5py
import numpy as np

out = Path(__file__).resolve().parents[1] / "crates/shiki-interpreter/tests/fixtures/hdf5"
if len(sys.argv) > 1:
    out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
expected = {}


def plain(value):
    """JSON of a value. Floats keep all bits as hex text, integers are text."""
    if isinstance(value, h5py.Empty):
        return {"shape": [0], "values": []}
    a = np.asarray(value)
    if a.dtype.kind == "f":
        values = [float(x).hex() if np.isfinite(x) else str(float(x)) for x in a.ravel().tolist()]
    elif a.dtype.kind in "iub":
        values = [str(int(x)) for x in a.ravel().tolist()]
    else:
        values = [x.decode() if isinstance(x, bytes) else x for x in a.ravel().tolist()]
    return {"shape": list(a.shape), "values": values}


def record(name):
    objects = {}

    def visit(path, item):
        node = {"attributes": {k: plain(v) for k, v in item.attrs.items()}}
        if isinstance(item, h5py.Dataset):
            node.update(plain(item[()]), dtype=item.dtype.newbyteorder("=").name if item.dtype.kind in "iuf" else "text")
            node["chunk"] = list(item.chunks or [])
            node["limits"] = [-1 if n is None else n for n in item.maxshape]
        objects["/" + path] = node

    with h5py.File(out / name) as f:
        visit("", f)
        f.visititems(visit)
    expected[name] = objects


def fill(f):
    """The same content in the old and the new file format."""
    f.attrs["title"] = "水の軌跡"
    f.attrs["version"] = np.array([1, 2], dtype="i4")
    f.attrs["ascii"] = np.bytes_("fixed")
    f.attrs["names"] = np.array(["O", "H", "水素"], dtype=h5py.string_dtype())
    f.attrs["fixed_utf8"] = np.array(["é".encode(), b"ab"], dtype=h5py.string_dtype("utf-8", 4))
    f.attrs["empty"] = h5py.Empty("f4")
    g = f.create_group("run/frames")
    g.attrs["dt"] = np.float32(0.5)
    g.attrs["matrix"] = np.arange(6, dtype=">f8").reshape(2, 3) / 4
    pos = np.arange(5 * 3 * 3, dtype="f4").reshape(5, 3, 3) / 8 - 2
    x = g.create_dataset("positions", data=pos, chunks=(2, 2, 3), compression="gzip", shuffle=True)
    x.attrs["units"] = "Å"
    g.create_dataset("energy", data=np.array([[-1.5, np.inf], [np.nan, 1e-300]]))
    g.create_dataset("checked", data=np.arange(14, dtype="i8") - 7, chunks=(4,), fletcher32=True, compression="gzip")
    t = f.create_group("types")
    for code in ["i1", "u1", "<i2", ">i2", "<u2", ">u2", "<i4", ">i4", "<u4", ">u4", "<i8", ">i8", "<u8", ">u8"]:
        dtype = np.dtype(code)
        info = np.iinfo(dtype)
        high = min(info.max, 2**63 - 1)
        name = dtype.name + ("_be" if code[0] == ">" else "")
        t.create_dataset(name, data=np.array([[info.min, 1], [2, high]], dtype=dtype))
    for code in ["<f2", ">f2", "<f4", ">f4", "<f8", ">f8"]:
        dtype = np.dtype(code)
        name = dtype.name + ("_be" if code[0] == ">" else "")
        t.create_dataset(name, data=np.array([0.5, -2.25, 1e3], dtype=dtype))
    t.create_dataset("scalar", data=np.int32(-7))
    t.create_dataset("flag", data=np.array([True, False, True]))
    t.create_dataset("symbols", data=["O", "H", "", "水"], dtype=h5py.string_dtype())
    t.create_dataset("fixed", data=np.array([b"ab", b"abcd"], dtype="S4"))
    t.create_dataset("none", shape=(0, 3), dtype="f8", maxshape=(None, 3))
    t["int64_named"] = np.dtype("i8")
    t.create_dataset("committed", data=[5, 6], dtype=t["int64_named"])
    s = f.create_group("storage")
    dcpl = h5py.h5p.create(h5py.h5p.DATASET_CREATE)
    dcpl.set_layout(h5py.h5d.COMPACT)
    space = h5py.h5s.create_simple((2, 2))
    d = h5py.h5d.create(s.id, b"compact", h5py.h5t.IEEE_F64LE, space, dcpl)
    d.write(h5py.h5s.ALL, h5py.h5s.ALL, np.array([[1.0, 2.0], [3.0, 4.0]]))
    s.create_dataset("unwritten", shape=(3,), dtype="i2", fillvalue=-9)
    d = s.create_dataset("sparse", shape=(7, 5), dtype="i4", chunks=(3, 2), fillvalue=7)
    d[4, 3] = 1
    d = s.create_dataset("growing", shape=(3, 4), maxshape=(None, 4), dtype="f8", chunks=(2, 3))
    d[:] = np.arange(12).reshape(3, 4)
    d.resize((5, 4))


# HDF5 1.0 structures: superblock 0, symbol tables, version 1 headers and trees.
with h5py.File(out / "earliest.h5", "w", libver=("earliest", "v108")) as f:
    fill(f)
# Newest structures: superblock 3, version 2 headers, link messages and the
# version 4 and 5 chunk indexes.
with h5py.File(out / "latest.h5", "w", libver="latest") as f:
    fill(f)

# Every chunk index of the new format, plain and filtered.
with h5py.File(out / "indexes.h5", "w", libver=("v110", "v110")) as f:
    for name, options in {"plain": {}, "gzip": {"compression": "gzip"}}.items():
        g = f.create_group(name)
        a = np.arange(60, dtype="i4").reshape(6, 10)
        g.create_dataset("single", data=a, chunks=(6, 10), **options)
        g.create_dataset("fixed", data=a, chunks=(2, 3), maxshape=(8, 12), **options)
        g.create_dataset("extensible", data=a, chunks=(2, 3), maxshape=(8, None), **options)
        g.create_dataset("tree", data=a, chunks=(2, 3), maxshape=(None, None), **options)
    # An implicit index needs early allocation.
    dcpl = h5py.h5p.create(h5py.h5p.DATASET_CREATE)
    dcpl.set_chunk((2, 3))
    dcpl.set_alloc_time(h5py.h5d.ALLOC_TIME_EARLY)
    d = h5py.h5d.create(f.id, b"implicit", h5py.h5t.STD_I32LE, h5py.h5s.create_simple((6, 10), (8, 12)), dcpl)
    d.write(h5py.h5s.ALL, h5py.h5s.ALL, np.ascontiguousarray(a))

# Large enough for pages of the array indexes and inner nodes of the trees.
with h5py.File(out / "deep_v110.h5", "w", libver=("v110", "v110")) as f:
    one = np.arange(3000, dtype="u2")
    f.create_dataset("fixed", data=one, chunks=(1,))
    f.create_dataset("extensible", shape=(9000,), maxshape=(None,), dtype="u1", chunks=(1,), fillvalue=3)
    for at in [0, 3, 4, 40, 900, 5000, 8999]:
        f["extensible"][at] = at % 251
    f.create_dataset("tree", data=one[:1200].reshape(40, 30), chunks=(1, 1), maxshape=(None, None))
    # Dense links and attributes.
    g = f.create_group("many")
    for i in range(1500):
        g[f"item{i:04}"] = h5py.SoftLink(f"/target/{i}")
    g["last"] = np.int8(3)
    for i in range(40):
        g.attrs[f"attribute{i:02}"] = i * 11
    # A huge heap object.
    g.attrs["huge"] = np.arange(2000, dtype="f8")
with h5py.File(out / "deep_v0.h5", "w", libver=("earliest", "v108")) as f:
    f.create_dataset("tree", data=one[:1200].reshape(40, 30), chunks=(1, 1), maxshape=(None, None))
    g = f.create_group("many")
    for i in range(300):
        g[f"item{i:04}"] = h5py.SoftLink(f"/target/{i}")
    g["last"] = np.int8(3)

# A user block, and creation order in every header.
with h5py.File(out / "userblock.h5", "w", userblock_size=512, track_order=True) as f:
    f["b"] = [1.5, 2.5]
    f["a"] = np.array([3, 4], dtype="i2")
    f["b"].attrs["z"] = 1
    f["b"].attrs["a"] = 2

for name in ["earliest", "latest", "indexes", "deep_v110", "deep_v0", "userblock"]:
    record(name + ".h5")

# Valid files with features that are listed, but not read.
with h5py.File(out / "unsupported.h5", "w") as f:
    a = np.arange(100, dtype="i4")
    f.create_dataset("lzf", data=a, compression="lzf")
    f.create_dataset("scaleoffset", data=a, scaleoffset=0, chunks=(50,))
    f.create_dataset("compound", data=np.zeros(2, dtype=[("x", "f4"), ("n", "i4")]))
    f.create_dataset("array", (2,), dtype="(3,)f4")
    f.create_dataset("ragged", (1,), dtype=h5py.vlen_dtype(np.int32))
    f.create_dataset("complex", data=np.array([1 + 2j]))
    f.create_dataset("reference", data=f["lzf"].ref, dtype=h5py.ref_dtype)
    f.create_dataset("opaque", data=np.void(b"abc"))
    t = h5py.h5t.IEEE_F32LE.copy()
    t.set_ebias(100)
    h5py.h5d.create(f.id, b"float", t, h5py.h5s.create_simple((1,)))
    f.create_dataset("large", data=np.array([1, 2**64 - 1], dtype="u8"))
    f.create_dataset("outside", (4,), dtype="f8", external="missing.raw")
    f.create_dataset("huge", (2**20 + 1,), dtype="i1")
    f.create_dataset("wide", (2**40, 2**40), dtype="i1", chunks=(1024, 1024))
    layout = h5py.VirtualLayout(shape=(4,), dtype="i4")
    layout[:] = h5py.VirtualSource("missing.h5", "x", shape=(4,))
    f.create_virtual_dataset("virtual", layout)
    f["lzf"].attrs["pair"] = np.zeros((), dtype=[("x", "f4"), ("n", "i4")])
    f["lzf"].attrs["large"] = np.uint64(2**64 - 1)
    f["soft"] = h5py.SoftLink("/lzf")
    f["external"] = h5py.ExternalLink("other.h5", "/x")
with h5py.File(out / "cycle.h5", "w") as f:
    g = f.create_group("a/b")
    g["up"] = f["a"]

# One chunk at the limit of 8 MiB, with the checksum inside the compressed data.
with h5py.File(out / "limit.h5", "w") as f:
    dcpl = h5py.h5p.create(h5py.h5p.DATASET_CREATE)
    dcpl.set_chunk((2**20,))
    dcpl.set_fletcher32()
    dcpl.set_deflate(9)
    d = h5py.h5d.create(f.id, b"x", h5py.h5t.IEEE_F64LE, h5py.h5s.create_simple((2**20,)), dcpl)
    d.write(h5py.h5s.ALL, h5py.h5s.ALL, np.arange(2**20) % 16 / 4)

# A dataset whose path has 64 parts, the most the reader follows, and 65.
for depth in [64, 65]:
    with h5py.File(out / f"depth{depth}.h5", "w", libver="latest") as f:
        f["/g" * (depth - 1) + "/x"] = np.int8(depth)

(out / "expected.json").write_text(json.dumps(expected, ensure_ascii=False, separators=(",", ":")) + "\n",
                                   encoding="utf-8", newline="\n")
for p in sorted(out.iterdir()):
    print(p.stat().st_size, p.name)
