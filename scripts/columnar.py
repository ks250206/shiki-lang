"""Convert small, trusted Shiki tables to Arrow IPC files or Parquet and back.

Use a fixed local Python environment via std.columnar. This process has the
host Python user's filesystem permissions, independent of Shiki's Fs roots.
"""

import json
import math
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.parquet as pq


TYPES = {
    "Strings": pa.string(),
    "Ints": pa.int64(),
    "Floats": pa.float64(),
    "Bools": pa.bool_(),
}
FILE_LIMIT = 4 * 1024 * 1024
PIPE_LIMIT = 65536


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON field")
    return obj


def schema_check(schema, rows):
    require(1 <= len(schema) <= 64 and 0 <= rows <= 65536 // len(schema),
            "table exceeds 64 columns or 65536 cells")
    require(len(set(schema.names)) == len(schema), "duplicate column")
    for field in schema:
        require(1 <= len(field.name.encode()) <= 256, "invalid column name")
        require(field.type in TYPES.values(), "unsupported column type")


def validate(tag, nullable, values):
    checks = {
        "Strings": lambda v: type(v) is str,
        "Ints": lambda v: type(v) is int and -(2**63) <= v < 2**63,
        "Floats": lambda v: type(v) is float and math.isfinite(v),
        "Bools": lambda v: type(v) is bool,
    }
    for value in values:
        require(nullable if value is None else checks[tag](value), "invalid value")


def from_shiki(payload):
    columns = json.loads(payload.decode(), object_pairs_hook=unique)
    require(isinstance(columns, list) and 1 <= len(columns) <= 64, "invalid frame")
    fields, data = [], []
    for column in columns:
        require(isinstance(column, dict) and len(column) == 1, "invalid column")
        tag, args = next(iter(column.items()))
        require(tag in TYPES and isinstance(args, list) and len(args) == 1,
                "invalid variant")
        s = args[0]
        require(isinstance(s, dict) and set(s) == {"name", "nullable", "values"},
                "invalid series")
        name, nullable, values = s["name"], s["nullable"], s["values"]
        require(isinstance(name, str) and isinstance(nullable, bool)
                and isinstance(values, list), "invalid series fields")
        require(not data or len(values) == len(data[0]), "column length mismatch")
        validate(tag, nullable, values)
        fields.append(pa.field(name, TYPES[tag], nullable=nullable))
        data.append(values)
    schema = pa.schema(fields)
    schema_check(schema, len(data[0]))
    return pa.Table.from_arrays(data, schema=schema)


def to_shiki(table):
    schema_check(table.schema, table.num_rows)
    require(table.nbytes <= FILE_LIMIT, "oversized decoded table")
    columns = []
    for field, array in zip(table.schema, table.columns):
        tag = next(tag for tag, dtype in TYPES.items() if field.type == dtype)
        values = array.to_pylist()
        validate(tag, field.nullable, values)
        columns.append({tag: [{"name": field.name, "nullable": field.nullable,
                               "values": values}]})
    payload = json.dumps(columns, allow_nan=False, ensure_ascii=False,
                         separators=(",", ":")).encode()
    require(len(payload) <= PIPE_LIMIT, "result exceeds Process.run limit")
    return payload


def read_bytes(path):
    require(path.is_file() and not path.is_symlink(), "expected regular file")
    with path.open("rb") as f:
        payload = f.read(FILE_LIMIT + 1)
    require(len(payload) <= FILE_LIMIT, "input exceeds 4 MiB")
    return payload


def read(source):
    buf = pa.BufferReader(read_bytes(source))
    if source.suffix == ".arrow":
        reader = pa.ipc.open_file(buf)
        schema_check(reader.schema, 0)
        require(reader.num_record_batches <= 1024, "too many batches")
        batches, rows, size = [], 0, 0
        for i in range(reader.num_record_batches):
            batch = reader.get_batch(i)
            rows += batch.num_rows
            size += batch.nbytes
            schema_check(reader.schema, rows)
            require(size <= FILE_LIMIT, "oversized Arrow table")
            batches.append(batch)
        table = pa.Table.from_batches(batches, schema=reader.schema)
    elif source.suffix == ".parquet":
        reader = pq.ParquetFile(buf, thrift_string_size_limit=FILE_LIMIT,
                                thrift_container_size_limit=65536)
        schema_check(reader.schema_arrow, reader.metadata.num_rows)
        require(reader.num_row_groups <= 1024, "too many row groups")
        size = sum(reader.metadata.row_group(i).total_byte_size
                   for i in range(reader.num_row_groups))
        require(0 <= size <= FILE_LIMIT, "oversized Parquet table")
        table = reader.read(use_threads=False)
    else:
        raise ValueError("expected .arrow or .parquet")
    return to_shiki(table)


def write(staging, target):
    table = from_shiki(read_bytes(staging))
    buf = pa.BufferOutputStream()
    if target.suffix == ".arrow":
        with pa.ipc.new_file(buf, table.schema) as writer:
            writer.write_table(table)
    elif target.suffix == ".parquet":
        pq.write_table(table, buf, compression="NONE")
    else:
        raise ValueError("expected .arrow or .parquet")
    data = buf.getvalue()
    require(len(data) <= FILE_LIMIT, "output exceeds 4 MiB")
    with target.open("xb") as f:
        f.write(data)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "read":
        sys.stdout.buffer.write(read(Path(sys.argv[2])))
    elif len(sys.argv) == 4 and sys.argv[1] == "write":
        write(Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        raise SystemExit("usage: columnar.py read FILE | write STAGING.json FILE")
