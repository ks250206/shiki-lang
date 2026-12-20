import { tree, users, groups, type Tree, type Option, type User } from "./pkg/index.js";
const result: Option<Tree> = tree({tag: "Some", value: {tag: "Label", value: { text: "a", count: 2 }}});
const rows: ReadonlyMap<string, ReadonlyArray<User>> = users(new Map([["g", [{id: 2, name: "a"}]]]));
const id: bigint = rows.get("g")![0].id;
const sets = groups({tag: "Ok", value: new Set([1, 2])});
if (sets.tag === "Ok") {
  const values: ReadonlySet<bigint> = sets.value;
  // @ts-expect-error output is read-only
  values.add(1n);
}
// @ts-expect-error a Pair has exactly two children
tree({tag: "Some", value: {tag: "Pair", value: [{tag: "Empty"}]}});
