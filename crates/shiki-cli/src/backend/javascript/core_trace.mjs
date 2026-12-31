function $trap(error, parent, name) {
  const e = overflow(error);
  if (e?.span && !e?.frames) {
    e.frames = [[name, e.span.split(":").map(Number)]];
    for (let c = parent; c.depth; c = c.parent)
      if (c.call != null) e.frames.push([c.name, c.call.split(":").map(Number)]);
  }
  return e;
}
