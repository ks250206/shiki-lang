using System;
using static ShikiMatrix;

var lo = (sbyte.MinValue, short.MinValue, int.MinValue, long.MinValue, Int128.MinValue,
          byte.MinValue, ushort.MinValue, uint.MinValue, ulong.MinValue, UInt128.MinValue);
var hi = (sbyte.MaxValue, short.MaxValue, int.MaxValue, long.MaxValue, Int128.MaxValue,
          byte.MaxValue, ushort.MaxValue, uint.MaxValue, ulong.MaxValue, UInt128.MaxValue);
if (widths(lo) != lo || widths(hi) != hi) throw new Exception("widths");
if (halves((1.00048828125f, 1.00390625f)) != (1f, 1f)) throw new Exception("round");
var (a,b) = halves((-0.0f, float.NaN));
if (!float.IsNegative(a) || !float.IsNaN(b)) throw new Exception("special");
var p = new Packet(new[] { ((sbyte)-1, (1.5f,2f)) }, new[] { ("g", (new ushort[] {2,1,2}, UInt128.MaxValue)) });
var result = relay(new Result<Option<Message>, (int, string)>.Ok(new Option<Message>.Some(new Message.Data(p))));
if (result is not Result<Option<Message>, (int, string)>.Ok { Value: Option<Message>.Some { Value: Message.Data d } }
    || d.Item0.groups[0].Item2.Item1.Length != 2 || d.Item0.samples[0] != p.samples[0])
    throw new Exception("nested");
