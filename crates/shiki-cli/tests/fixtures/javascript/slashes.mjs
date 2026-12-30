// Slashes that divide and slashes that start a regular expression, for the
// minifier. A wrong guess takes the text in between for something else.
function postfix() { let a = 6; let x = a++ / 2; let s = "a/b"; return [x, a-- / 7, s, "  kept  "]; }
function prefix() {
  let a = 6;
  const b = a
  ++a / 2;
  return [b, a, ++a / 2, - --a / 2, "a/b", "  kept  "];
}
function property() {
  const o = { new: 6, of: 4, in: { return: 8 }, if: (x) => x }; let x = o.new / 2; let s = "a/b";
  return [x, o?.of / 2, o.in.return / 2, o . new / 3, o.if (6) / 2, s, "  kept  "];
}
function numbers() { let x = 6. / 2; let s = "a/b"; return [x, 6.5 / 2, .5 / 2, 1.e1 / 2, 5e+1 / 2, 0xe / 2, x ?.5 / 2 : 0, 6. in [], s, "  kept  "]; }
function conditions() {
  const found = [];
  if (true) /a  b/.test("a  b") && found.push(1);
  if (true) /[//]/.test("/") && found.push(2);
  if (true) /a \/* b *\/ c/.test("a /* b */ c") && found.push(3);
  for (const x of /a  b/.exec("a  b")) found.push(x);
  for (let i = 0; i < 1; i++) /  c/.test("  c") && found.push(4);
  let n = 1;
  while (n--) /  d/.test("  d") && found.push(5);
  do n++; while (n < 3) /  e/.test("  e") && found.push((n) / 2);
  if (false) n = 0; else /  f/.test("  f") && found.push(6);
  return found;
}
function blocks() {
  const found = [];
  { const x = 1; }
  /a  b/.test("a  b") && found.push(1);
  function f() {}
  /  c/.test("  c") && found.push(2);
  class C { static of = 6; static m() { return 8; } }
  /  d/.test("  d") && found.push(C.of / 2, C.m() / 2);
  const g = () => { }
  /  e/.test("  e") && found.push(3);
  switch (1) { case 1: { found.push(4); } /  f/.test("  f") && found.push(5); }
  label: { break label }
  /  g/.test("  g") && found.push(6);
  return found;
}
function values() {
  const o = { valueOf() { return 6; } }, n = { a: 6 }.a / 2, s = "a/b";
  const f = function () { return 1; } / 2, c = class { static x = { a: 1 } } / 2, m = {} / 2;
  return [n, f, c, m, o / 2, [6] / 2, `${6}` / 2, "6" / 2, /a/ / 2, (true ? { a: 6 } : {}).a / 2, s, "  kept  "];
}
async function templates() {
  const x = `${ (await /}/).source + `  inner  ` }  outer  `;
  const y = `${ { a: 6 }.a / 2 }  ${ typeof /}  `/ }  ${ new RegExp(/`  }/).source }  `;
  return [x, y, "  kept  "];
}
function* yields() { const x = yield /}  /.source; yield void /}  "/; yield x; }
function operators() {
  const has = /a  b/g instanceof RegExp && !(/a/ in { b: 1 }) && "/a/" in { "/a/": /  "/ };
  const old = { b: /  '/ }; delete /  "/.missing;
  try { throw /  "/; } catch (e) { return [has, old.b.source, e.source, "  kept  "]; }
}
function kept() {
  return 42; // Copyright 2026
}
function same(x) { return x /* a
  b */ / 2; }
export const results = [postfix(), prefix(), property(), numbers(), conditions(), blocks(), values(),
  await templates(), [...yields()], operators(), kept(), same(6)];
