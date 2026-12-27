// Run with the emitted module in a private working directory on Linux.
import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import { openSync, closeSync } from "node:fs";
import { exists, read, save } from "./files.mjs";

const options = { files: { root: "data", allow: ["read", "create", "modify"] } };
const ok = value => ({ tag: "Ok", value });
const err = error => ({ tag: "Err", error });
const unavailable = "FileSystem requires Node.js on Linux with /proc/self/fd";
await fs.mkdir("data/sub");
await fs.writeFile("data/sub/item", "inner");
await fs.mkdir("outside");
await fs.writeFile("outside/item", "outer");
await fs.symlink("../outside", "data/link");
await fs.symlink("missing", "data/dangling");
await fs.symlink("sub", "data/internal");

for (const p of [".", "./", "item", "sub", "sub/", "sub/.", "./sub//item", "link", "dangling"])
  assert.deepEqual(await exists(p, options), ok(true), p);
for (const p of ["absent", "absent/item", "sub/missing", "missing/.", "missing/"])
  assert.deepEqual(await exists(p, {read_root:"data"}), ok(false), p);
for (const p of ["item/", "item/.", "item/child"])
  assert.deepEqual(await exists(p, options), err("not a directory: " + p));
for (const p of ["", "/item", "sub/../item", "a:b", "a\\b", "a\0b"])
  assert.deepEqual(await exists(p, options), err("expected a relative path inside the granted directory"));
for (const p of ["link/", "link/.", "link/item", "internal/item", "dangling/item"])
  assert.equal((await exists(p, options)).tag, "Err", p);
assert.deepEqual(await exists("item", {create_root:"data"}), err("permission denied: Fs.exists"));
assert.equal((await read("link/item", options)).tag, "Err");
assert.equal((await save("link/new", options)).tag, "Err");

// Expose internal helpers only in this test copy. Pause at specific fs calls
// without adding test hooks to production or modifying Node's global fs.
await fs.writeFile("instrumented.mjs", (await fs.readFile("files.mjs", "utf8")) +
  "\nexport { withHost, hostTask };\n");
const { withHost, hostTask } = await import("./instrumented.mjs");
const call = (ctx, op, name, value) => hostTask(op, "0:0:0", ctx, name, value);
await withHost(options, async ctx => {
  const host = ctx.host;
  assert.equal(host.read_root, host.create_root);
  assert.equal(host.read_root, host.modify_root);
  for (const [op, name, value] of [
    ["Fs.list", "link"], ["Fs.create_dir", "link/dir"], ["Fs.read_bytes", "link/item"],
    ["Fs.write_bytes", "link/new", [1n]], ["Fs.replace_text", "link/item", "changed"],
    ["Fs.replace_bytes", "link/item", [1n]],
  ]) assert.equal((await call(ctx, op, name, value)).tag, "Err", op);
  // Move an opened directory and give its original name to another directory.
  host.fs = {...fs, async open(path, flags) {
    const dir = await fs.open(path, flags);
    assert.equal(path, "/proc/self/fd/" + host.read_root.fd + "/sub");
    await fs.rename("data/sub", "data/moved");
    await fs.mkdir("data/sub");
    return dir;
  }};
  assert.deepEqual((await call(ctx, "Fs.exists", "sub/item")).fields, [true]);
  host.fs = {...fs, async lstat(path) {
    await fs.rmdir("data/sub");
    return fs.lstat(path);
  }};
  const deleted = await call(ctx, "Fs.exists", "sub/item");
  assert.equal(deleted.tag, "Err");
  assert.deepEqual(deleted.fields, [unavailable]);
  // Some shared filesystems retain a nonzero link count after deletion.
  host.fs = {...fs, async readlink() { return "/data (deleted)"; }};
  assert.deepEqual((await call(ctx, "Fs.exists", "missing")).fields, [unavailable]);
  host.fs = {...fs, async stat() { return fs.stat("outside", {bigint:true}); }};
  assert.deepEqual((await call(ctx, "Fs.exists", "missing")).fields, [unavailable]);
  host.fs = {...fs, async stat() { throw new Error("procfs unavailable"); }};
  assert.deepEqual((await call(ctx, "Fs.exists", "missing")).fields, [unavailable]);
});
assert.deepEqual(await fs.readdir("outside"), ["item"]);
assert.equal(await fs.readFile("outside/item", "utf8"), "outer");

// Even when the callback returns first, a pending lookup owns the root
// until it settles. A subsequent invocation cannot use a stale fd number.
let root, fd, pending, captured;
await withHost(options, async ctx => {
  captured = ctx;
  root = ctx.host.read_root;
  fd = root.fd;
  ctx.host.fs = {...fs, async lstat(path) {
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(root.fd, fd);
    return fs.lstat(path);
  }};
  pending = call(ctx, "Fs.exists", "item");
});
assert.equal(root.fd, -1);
assert.deepEqual((await pending).fields, [true]);
const reused = openSync("outside", "r");
try {
  assert.equal(reused, fd);
  assert.equal((await call(captured, "Fs.exists", "item")).tag, "Err");
} finally {
  closeSync(reused);
}
