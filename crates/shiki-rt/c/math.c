static U scalar(Context *ctx, const Site *s, Slot *out, U op, int64_t x, int64_t y) {
  int64_t z;
  switch (op) {
  case 22:
  case 23:
  case 24: {
    uint64_t u = (uint64_t)x, v = (uint64_t)y;
    if (op == 22) {
      z = (int64_t)(u + v);
      if (((x ^ z) & (y ^ z)) < 0)
        goto overflow;
    }
    if (op == 23) {
      z = (int64_t)(u - v);
      if (((x ^ y) & (x ^ z)) < 0)
        goto overflow;
    }
    if (op == 24) {
      uint64_t ax = x < 0 ? 0 - u : u, ay = y < 0 ? 0 - v : v;
      if (ay && ax > ((uint64_t)INT64_MAX + ((x < 0) != (y < 0))) / ay)
        goto overflow;
      z = (int64_t)(u * v);
    }
    break;
  }
  case 25:
  case 26:
    if (!y)
      return report(ctx, s, 2, "division by zero");
    if (x == INT64_MIN && y == -1)
      goto overflow;
    z = op == 25 ? x / y : x % y;
    break;
  case 27:
    if (x == INT64_MIN)
      goto overflow;
    z = -x;
    break;
  case 28:
    out->kind = BOOLEAN;
    out->word = !x;
    return 0;
  case 29:
    out->kind = BOOLEAN;
    out->word = s->imm == 0   ? x == y
                : s->imm == 1 ? x != y
                : s->imm == 2 ? x < y
                : s->imm == 3 ? x <= y
                : s->imm == 4 ? x > y
                              : x >= y;
    return 0;
  default:
    return report(ctx, s, 9, "invalid scalar operation");
  }
  out->kind = INTEGER;
  out->word = z;
  return 0;
overflow:
  return report(ctx, s, 1, "integer overflow");
}
