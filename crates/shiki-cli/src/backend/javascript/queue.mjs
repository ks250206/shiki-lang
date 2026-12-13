// Same persistent Braun tree as queue.rs. An item's serial breaks ties
// without comparing payloads or invoking its key function a second time.
function emptyQueue(op, selector, span) {
  const queue = op === "Deque.new" || op === "to_deque" ? "Deque" : "BinaryHeap";
  const direction = op.includes("min") ? 1 : -1;
  return aggregate({queue, selector, direction, size: 0, serial: 0n, root: null}, [selector], span);
}
function queueNode(item, left, right) {
  return {item, left, right, [depth]: Math.max(item.value?.[depth] ?? 0, left?.[depth] ?? 0, right?.[depth] ?? 0)};
}
function queueChange(v, root, size, serial, span) {
  return aggregate({...v, root, size, serial}, [v.selector, root], span);
}
function priority(v, x, y, ctx, span) {
  return v.direction * compare(x.key, y.key, ctx, span) || compare(x.serial, y.serial, ctx, span);
}
function queuePush(ctx, v, value, front, span) {
  function insert(n, i, item) {
    if (!n) return queueNode(item, null, null);
    if (front) return queueNode(item, insert(n.right, 0, n.item), n.left);
    let head = n.item;
    if (v.queue === "BinaryHeap" && priority(v, item, head, ctx, span) < 0) [head, item] = [item, head];
    return i % 2 ? queueNode(head, insert(n.left, (i - 1) / 2, item), n.right)
      : queueNode(head, n.left, insert(n.right, (i - 2) / 2, item));
  }
  const key = v.queue === "Deque" ? undefined : sortable(v.selector ? invoke(ctx, v.selector, span, value) : value);
  const serial = v.serial + 1n;
  const root = insert(v.root, v.size, {value, key, serial});
  return queueChange(v, root, v.size + 1, serial, span);
}
function queuePop(v, back, span, ctx = hookRoot) {
  function removeFirst(n) {
    return n.left ? queueNode(n.left.item, n.right, removeFirst(n.left)) : null;
  }
  let last;
  function removeLast(n, i) {
    if (!i) { last = n.item; return null; }
    return i % 2 ? queueNode(n.item, removeLast(n.left, (i - 1) / 2), n.right)
      : queueNode(n.item, n.left, removeLast(n.right, (i - 2) / 2));
  }
  function sift({left, right}) {
    if (left && priority(v, left.item, last, ctx, span) < 0 && (!right || priority(v, left.item, right.item, ctx, span) < 0))
      return queueNode(left.item, sift(left), right);
    if (right && priority(v, right.item, last, ctx, span) < 0)
      return queueNode(right.item, left, sift(right));
    return queueNode(last, left, right);
  }
  let root = !back && v.queue === "Deque" ? removeFirst(v.root) : removeLast(v.root, v.size - 1);
  if (root && v.queue === "BinaryHeap") root = sift(root);
  const next = queueChange(v, root, v.size - 1, v.serial, span);
  return [(back ? last : v.root.item).value, next];
}
function* priorityOrder(v, ctx = hookRoot, span = "0:0:0") {
  while (v.size) {
    const [item, rest] = queuePop(v, false, span, ctx);
    yield item;
    v = rest;
  }
}
function queueItems(v, ctx = hookRoot, span = "0:0:0") {
  if (v.queue === "BinaryHeap") return [...priorityOrder(v, ctx, span)];
  const items = new Array(v.size);
  function fill(n, i, step) {
    if (!n) return;
    items[i] = n.item.value;
    fill(n.left, i + step, 2 * step);
    fill(n.right, i + 2 * step, 2 * step);
  }
  fill(v.root, 0, 1);
  return items;
}
function queueMethod(ctx, v, op, a, span, some, none) {
  switch (op) {
    case "len": return BigInt(v.size);
    case "is_empty": return !v.size;
    case "peek": case "front": return v.size ? some(v.root.item.value) : none();
    case "get": case "back": {
      let i = op === "back" ? v.size - 1 : Number(a);
      if (i < 0 || i >= v.size) return none();
      let node = v.root;
      while (i) {
        node = i % 2 ? node.left : node.right;
        i = Math.floor((i - 1) / 2);
      }
      return some(node.item.value);
    }
    case "push": case "push_front": case "push_back": return queuePush(ctx, v, a, op === "push_front", span);
    case "pop": case "pop_front": case "pop_back":
      return v.size ? some(variant("@tuple", queuePop(v, op === "pop_back", span, ctx), span)) : none();
  }
}
