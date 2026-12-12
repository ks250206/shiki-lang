"""Read and write trusted, local Shiki Signal[F64] files with h5py.

This helper runs with the Python user's OS permissions. Only approve the exact
commands and paths needed for the conversion, including the Python environment.
"""

import io
import json
import math
import os
from pathlib import Path
import sys

# This profile uses no dynamically loaded HDF5 filters or connectors.
os.environ["HDF5_PLUGIN_PRELOAD"] = "::"

import h5py
import numpy as np


FILE_LIMIT = 4 * 1024 * 1024
PIPE_LIMIT = 65536
# NumPy reports the storage width even for a custom, lower-precision type.
FILE_TYPES = {"<i8": h5py.h5t.STD_I64LE, "<f8": h5py.h5t.IEEE_F64LE, "u1": h5py.h5t.STD_U8LE}
DATASETS = {"timestamps_ms": "<i8", "values": "<f8", "valid": "u1"}
ATTRS = {"shiki_signal": "<i8", "period_ms": "<i8", "gain": "<f8", "offset": "<f8"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON field")
    return obj


def fields(obj, *keys):
    require(type(obj) is dict and set(obj) == set(keys), "invalid signal fields")


def millis(obj):
    fields(obj, "millis")
    value = obj["millis"]
    require(type(value) is int and -(2**63) <= value < 2**63, "invalid milliseconds")
    return value


def finite(value):
    return type(value) is float and math.isfinite(value)


def validate(signal):
    fields(signal, "period", "series")
    period = millis(signal["period"])
    require(period > 0, "expected a positive period")
    s = signal["series"]
    fields(s, "timestamps", "values", "unit", "calibration")
    unit, calibration = s["unit"], s["calibration"]
    require(type(unit) is str and unit.strip() and "\0" not in unit
            and len(unit.encode()) <= 80, "invalid unit")
    fields(calibration, "gain", "offset")
    gain, offset = calibration["gain"], calibration["offset"]
    require(finite(gain) and gain != 0 and finite(offset), "invalid calibration")
    times, values = s["timestamps"], s["values"]
    require(type(times) is list and type(values) is list
            and 1 <= len(times) == len(values) <= 65536, "invalid sample count")
    stamps = [millis(t) for t in times]
    for i, (stamp, value) in enumerate(zip(stamps, values)):
        # Proleptic Gregorian years 0000 through 9999, in UTC.
        require(-62167219200000 <= stamp < 253402300800000, "invalid timestamp")
        require(stamp == stamps[0] + period * i, "sample period mismatch")
        require(value is None or (finite(value) and math.isfinite(value * gain + offset)),
                "invalid sample")
    return stamps


def read_bytes(path, limit):
    require(path.is_file() and not path.is_symlink(), "expected a regular file")
    with path.open("rb") as f:
        payload = f.read(limit + 1)
    require(len(payload) <= limit, "input exceeds size limit")
    return payload


def encode(signal):
    payload = json.dumps(signal, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()
    require(len(payload) <= PIPE_LIMIT, "result exceeds Process.run limit")
    return payload


def write(staging, target):
    signal = json.loads(read_bytes(staging, PIPE_LIMIT).decode(), object_pairs_hook=unique)
    stamps = validate(signal)
    encode(signal)  # Also fit the Python-formatted response on a subsequent read.
    series = signal["series"]
    values = series["values"]
    buf = io.BytesIO()
    with h5py.File(buf, "w") as f:
        f.attrs.create("shiki_signal", 1, dtype="<i8")
        f.attrs.create("period_ms", signal["period"]["millis"], dtype="<i8")
        f.attrs["unit"] = series["unit"]
        for name in ("gain", "offset"):
            f.attrs.create(name, series["calibration"][name], dtype="<f8")
        f.create_dataset("timestamps_ms", data=stamps, dtype="<i8")
        f.create_dataset("values", data=[0.0 if v is None else v for v in values], dtype="<f8")
        f.create_dataset("valid", data=[v is not None for v in values], dtype="u1")
    require(buf.getbuffer().nbytes <= FILE_LIMIT, "oversized HDF5 file")
    with target.open("xb") as out:
        out.write(buf.getbuffer())


def read(source):
    buf = io.BytesIO(read_bytes(source, FILE_LIMIT))
    with h5py.File(buf, "r") as f:
        require(set(f) == DATASETS.keys() and set(f.attrs) == ATTRS.keys() | {"unit"},
                "expected Shiki signal schema")
        for name, dtype in ATTRS.items():
            attr = f.attrs.get_id(name)
            require(attr.shape == () and attr.get_type() == FILE_TYPES[dtype]
                    and attr.dtype == np.dtype(dtype)
                    and not attr.dtype.metadata, "invalid numeric attribute")
        unit = f.attrs.get_id("unit")
        encoding = h5py.check_string_dtype(unit.dtype)
        require(unit.shape == () and encoding is not None
                and encoding.encoding == "utf-8" and encoding.length is None,
                "expected UTF-8 unit")
        require(f.attrs["shiki_signal"] == 1, "unsupported Shiki signal version")
        shape = None
        for name, dtype in DATASETS.items():
            require(isinstance(f.get(name, getlink=True), h5py.HardLink),
                    "expected a hard link")
            data = f[name]
            require(isinstance(data, h5py.Dataset) and data.ndim == 1
                    and 1 <= len(data) <= 65536 and data.id.get_type() == FILE_TYPES[dtype]
                    and data.dtype == np.dtype(dtype)
                    and not data.dtype.metadata, "invalid signal dataset")
            layout = data.id.get_create_plist()
            require(layout.get_layout() == h5py.h5d.CONTIGUOUS
                    and not layout.get_external_count() and not layout.get_nfilters(),
                    "expected local contiguous storage")
            require(shape is None or data.shape == shape, "signal shape mismatch")
            shape = data.shape
        stamps = f["timestamps_ms"][:].tolist()
        values = f["values"][:].tolist()
        valid = f["valid"][:].tolist()
        require(all(b == 1 or (b == 0 and v == 0.0) for b, v in zip(valid, values)),
                "invalid missing-value mask or padding")
        signal = {
            "period": {"millis": int(f.attrs["period_ms"])},
            "series": {
                "unit": f.attrs["unit"],
                "calibration": {k: float(f.attrs[k]) for k in ("gain", "offset")},
                "timestamps": [{"millis": t} for t in stamps],
                "values": [v if b else None for b, v in zip(valid, values)],
            },
        }
    validate(signal)
    return encode(signal)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "read":
        sys.stdout.buffer.write(read(Path(sys.argv[2])))
    elif len(sys.argv) == 4 and sys.argv[1] == "write":
        write(Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        raise SystemExit("usage: hdf5.py read FILE | write STAGING.json FILE")
