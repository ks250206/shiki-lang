"""Regenerate the reference fixtures for ADR 0100 (std.tiff, std.parquet,
std.netcdf, std.zarr, std.msgpack, std.protobuf) with the reference Python
implementations. Only needed to refresh the committed files; tests never
run Python. Requires: numpy pyarrow tifffile imagecodecs scipy "zarr<3"
msgpack protobuf. The Zarr v3 fixtures need zarr>=3 instead, so run the
script once in each environment; each run refreshes what its zarr can write.

    python3 scripts/format_fixtures.py
"""
import json
from pathlib import Path

import msgpack
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
import tifffile
import zarr
from google.protobuf import descriptor_pb2, descriptor_pool, message_factory
from scipy.io import netcdf_file

out = Path(__file__).resolve().parents[1] / "crates/shiki-interpreter/tests/fixtures/formats"
out.mkdir(parents=True, exist_ok=True)


def tiffs():
    stack = np.array(
        [[[p * 1000 + y * 10 + x for x in range(6)] for y in range(4)] for p in range(3)],
        dtype="<u2",
    )
    tifffile.imwrite(out / "stack_u16_le.tif", stack, byteorder="<", description="frame stack",
                     metadata=None, photometric="minisblack")
    rgb = np.array([[[x * 40 + 1, y * 50 + 2, (x + y) * 10 + 3] for x in range(5)] for y in range(4)], dtype="u1")
    tifffile.imwrite(out / "rgb_u8_be_deflate.tif", rgb, byteorder=">", photometric="rgb",
                     compression="zlib", predictor=True, metadata=None)
    f32 = np.array([[1.5, -2.25, 0.0, 3.0e10, -1.0e-3, 7.0, 7.0] for _ in range(3)], dtype="<f4")
    f32[1, 2] = np.nan
    tifffile.imwrite(out / "f32_packbits.tif", f32, compression="packbits", metadata=None,
                     photometric="minisblack")
    i16 = np.array([[(x * 37 - y * 101) % 3000 - 1500 for x in range(20)] for y in range(18)], dtype="<i2")
    tifffile.imwrite(out / "i16_lzw_tiled.tif", i16, tile=(16, 16), compression="lzw", metadata=None,
                     photometric="minisblack")
    f64 = np.array([[[0.5, 1.5], [2.5, 3.5], [4.5, 5.5]], [[-1, -2], [-3, -4], [-5, -6]],
                    [[1e-9, 2e9], [3, 4], [5, 6]]], dtype="<f8")  # (3 samples, 3 rows, 2 cols)
    tifffile.imwrite(out / "unsupported_jpeg.tif", rgb, photometric="rgb", compression="jpeg", metadata=None)
    tifffile.imwrite(out / "f64_planar_rgb.tif", f64, photometric="rgb", planarconfig="separate",
                     metadata=None)


def parquets():
    table = pa.table({
        "id": pa.array(range(1, 13), type=pa.int64()),
        "count": pa.array([3, None, 5, 6, None, 8, 9, 10, 11, None, 13, 14], type=pa.int32()),
        "score": pa.array([0.5 * i - 1.0 for i in range(12)], type=pa.float64()),
        "ratio": pa.array([0.25 * i for i in range(12)], type=pa.float32()),
        "label": pa.array(["a", "b", "a", None, "c", "a", "b", "日本", "a", "c", "b", "a"]),
        "flag": pa.array([True, False, None, True, True, False, True, None, False, True, True, False]),
    })
    table = table.replace_schema_metadata({"units": "score=m", "source": "pyarrow"})
    pq.write_table(table, out / "mixed_snappy_dict.parquet", compression="snappy", row_group_size=5,
                   use_dictionary=True)
    pq.write_table(table, out / "mixed_gzip_v2.parquet", compression="gzip", data_page_version="2.0",
                   use_dictionary=["label"])
    pq.write_table(table, out / "mixed_plain.parquet", compression="none", use_dictionary=False)
    pq.write_table(table.select(["id"]), out / "unsupported_zstd.parquet", compression="zstd")
    pq.write_table(pa.table({"xs": pa.array([[1, 2], [3]])}), out / "unsupported_nested.parquet")
    # Decoded-size budget: two gzip row groups of one 5 MB string each, and one
    # 100 KB dictionary string repeated by 100 rows (10 MB once expanded).
    long = pa.table({"s": pa.array(["a" * 5_000_000, "b" * 5_000_000])})
    pq.write_table(long, out / "budget_pages.parquet", compression="gzip", row_group_size=1,
                   use_dictionary=False)
    repeated = pa.table({"s": pa.array(["c" * 100_000] * 100)})
    pq.write_table(repeated, out / "budget_dictionary.parquet", compression="gzip", use_dictionary=True)


def netcdfs():
    with netcdf_file(out / "weather_cdf1.nc", "w", version=1) as f:
        f.title = b"station data"
        f.history = b"created by scipy"
        f.createDimension("time", None)
        f.createDimension("station", 3)
        lat = f.createVariable("lat", "f8", ("station",))
        lat[:] = [35.68, 34.70, 43.06]
        lat.units = b"degrees_north"
        temp = f.createVariable("temp", "f4", ("time", "station"))
        temp[:] = [[20.5, 22.0, 15.25], [21.0, -9999.0, 16.0]]
        temp.units = b"degC"
        temp._FillValue = np.float32(-9999.0)
        pres = f.createVariable("pres", "i2", ("time", "station"))
        pres[:] = [[10132, 10100, 9990], [10120, 10090, 9985]]
        pres.units = b"hPa"
        pres.scale_factor = 0.1
        code = f.createVariable("code", "c", ("station",))
        code[:] = np.array([b"A", b"B", b"C"])
        flags = f.createVariable("flags", "b", ("station",))
        flags[:] = [-1, 0, 1]
        flags.valid_range = np.array([-1, 1], dtype="i1")
    with netcdf_file(out / "series_cdf2.nc", "w", version=2) as f:
        f.createDimension("t", None)
        v = f.createVariable("level", "i4", ("t",))
        v[:] = [1, -2, 300000, 4, 5]
        v.units = b"mm"


def zarrs():
    if not zarr.__version__.startswith("2"):
        return zarrs_v3()
    data = np.arange(30, dtype="<f8").reshape(5, 6) * 0.5 - 3.0
    z = zarr.open(str(out / "grid_v2.zarr"), mode="w", shape=(5, 6), chunks=(2, 4), dtype="<f8",
                  compressor=zarr.Zlib(level=5), fill_value=np.nan)
    z[:] = data
    z.attrs["units"] = "m s-1"
    z.attrs["long_name"] = "eastward wind"
    ints = np.arange(10, dtype=">i2").reshape(10) * -3
    zi = zarr.open(str(out / "ints_v2_gzip.zarr"), mode="w", shape=(10,), chunks=(4,), dtype=">i2",
                   compressor=zarr.GZip(level=1), fill_value=7)
    zi[:8] = ints[:8]  # last chunk never written: reads as fill_value


def zarrs_v3():
    a = zarr.create_array(store=str(out / "grid_v3.zarr"), shape=(5, 4), chunks=(2, 3), dtype="int32",
                          compressors=zarr.codecs.GzipCodec(level=3), fill_value=-1,
                          attributes={"units": "hPa"}, dimension_names=["y", "x"], overwrite=True)
    a[:4, :] = np.arange(16, dtype="int32").reshape(4, 4) * 10 - 50  # row 4 stays fill_value
    b = zarr.create_array(store=str(out / "nan_v3.zarr"), shape=(6,), chunks=(4,), dtype="float64",
                          compressors=None, fill_value=float("nan"), overwrite=True)
    b[:] = np.array([0.5, -1.5, 2.25, 3, 4, 5])


def msgpacks():
    value = {"nil": None, "t": True, "f": False, "pos": 7, "neg": -33, "u8": 200, "u16": 60000,
             "u32": 4000000000, "i64": -(2 ** 40), "f64": 1.5, "s": "日本語", "bin": b"\x00\xff",
             "arr": [1, [2, 3], {}], "big": list(range(20)), "long": "x" * 40,
             "ext": msgpack.ExtType(5, b"abc")}
    (out / "sample.msgpack").write_bytes(msgpack.packb(value, use_bin_type=True))
    (out / "float32.msgpack").write_bytes(msgpack.packb([1.25], use_single_float=True))


def protobufs():
    f = descriptor_pb2.FileDescriptorProto(name="demo.proto", package="demo", syntax="proto3")
    m = f.message_type.add(name="Reading")
    fields = [("id", 1, "TYPE_INT64"), ("name", 2, "TYPE_STRING"), ("value", 3, "TYPE_DOUBLE"),
              ("ok", 4, "TYPE_BOOL"), ("delta", 5, "TYPE_SINT32"), ("raw", 6, "TYPE_BYTES"),
              ("ratio", 7, "TYPE_FLOAT"), ("mask", 8, "TYPE_FIXED32"), ("stamp", 9, "TYPE_SFIXED64"),
              ("big", 10, "TYPE_UINT64"), ("neg", 11, "TYPE_INT32")]
    for name, number, kind in fields:
        m.field.add(name=name, number=number, type=getattr(descriptor_pb2.FieldDescriptorProto, kind),
                    label=descriptor_pb2.FieldDescriptorProto.LABEL_OPTIONAL)
    m.field.add(name="samples", number=12, type=descriptor_pb2.FieldDescriptorProto.TYPE_SINT64,
                label=descriptor_pb2.FieldDescriptorProto.LABEL_REPEATED)
    m.field.add(name="child", number=13, type=descriptor_pb2.FieldDescriptorProto.TYPE_MESSAGE,
                label=descriptor_pb2.FieldDescriptorProto.LABEL_OPTIONAL, type_name=".demo.Reading")
    pool = descriptor_pool.DescriptorPool()
    pool.Add(f)
    Reading = message_factory.GetMessageClass(pool.FindMessageTypeByName("demo.Reading"))
    r = Reading(id=150, name="probe-1", value=-2.5, ok=True, delta=-3, raw=b"\x01\x02", ratio=0.75,
                mask=0xDEADBEEF, stamp=-1234567890123, big=2 ** 64 - 1, neg=-1, samples=[1, -1, 63, -64, 1000])
    r.child.name = "inner"
    r.child.id = 1
    (out / "reading.pb").write_bytes(r.SerializeToString())
    (out / "demo_descriptor.pb").write_bytes(f.SerializeToString())


if zarr.__version__.startswith("2"):
    tiffs()
    parquets()
    netcdfs()
    msgpacks()
    protobufs()
zarrs()
print(json.dumps(sorted(str(p.relative_to(out)) for p in out.rglob("*") if p.is_file())))
