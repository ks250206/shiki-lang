
// Appended to the runnable example for the .NET integration test.
if (args.Length != 0)
{
    try
    {
        ShikiProbe.noop();
        throw new Exception("Loaded an incompatible binary");
    }
    catch (TypeInitializationException ex)
        when (ex.InnerException is BadImageFormatException cause && cause.Message.Contains("SHA-256"))
    {
        Console.WriteLine("mismatch rejected");
        return;
    }
}

static void Require(bool condition)
{
    if (!condition) throw new Exception("Unexpected managed result");
}

static void Throws<T>(Action call, string message = "") where T : Exception
{
    try { call(); }
    catch (T error) when (error.Message.Contains(message)) { return; }
    throw new Exception($"Expected {typeof(T)} {message}");
}

var path = System.IO.Path.Combine(AppContext.BaseDirectory, "__LIBRARY__");
nint library = System.Runtime.InteropServices.NativeLibrary.Load(path);
try
{
    nint address = System.Runtime.InteropServices.NativeLibrary.GetExport(library, "shiki_cs_abi");
    var check = System.Runtime.InteropServices.Marshal.GetDelegateForFunctionPointer<Abi>(address);
    uint size = (uint)IntPtr.Size;
    Require(check(1, size, 2 * size) == 1);
    Require(check(2, size, 2 * size) == 0);
    Require(check(1, size + 1, 2 * size) == 0);
    Require(check(1, size, size) == 0);
}
finally
{
    System.Runtime.InteropServices.NativeLibrary.Free(library);
}

ShikiProbe.noop();
Require(ShikiProbe.invert(false) && !ShikiProbe.invert(true));
Require(ShikiCalibration.positive(1) && !ShikiCalibration.positive(0));
Require(ShikiCalibration.combine(long.MinValue, 0) == long.MinValue);
Throws<ShikiCalibration.CallException>(() => ShikiCalibration.combine(long.MaxValue, 1), "SHK-R001");
Require(ShikiCalibration.combine(long.MaxValue, 0) == long.MaxValue);
Require(ShikiProbe.single(float.Epsilon) == float.Epsilon);
Require(ShikiProbe.@class(new System.Text.Rune(0x1F9EA)).Value == 0x1F9EA);
Require(ShikiProbe.concat("a\0🧪", "水") == "a\0🧪水");
Require(ShikiProbe.echo("") == "");
Throws<System.Text.EncoderFallbackException>(() => ShikiProbe.echo("\ud800"));
Throws<ArgumentNullException>(() => ShikiProbe.echo(null!));
Throws<ArgumentNullException>(() => ShikiProbe.ints(null!));
Require(ShikiProbe.ints([]).Length == 0);
Require(ShikiProbe.floats([]).Length == 0);
Require(ShikiCalibration.calibrate([], 1.0).Length == 0);
long[] ids = [long.MinValue, 0, long.MaxValue];
long[] copy = ShikiProbe.ints(ids);
ids[0] = 42;
float[] values = [-0.0f, float.NaN, float.PositiveInfinity, 0.25f];
var floats = ShikiProbe.floats(values);
Require(float.IsNegative(floats[0]) && float.IsNaN(floats[1]) && floats.SequenceEqual(values));
System.Threading.Tasks.Parallel.For(0, 128, i =>
{
    Throws<ShikiProbe.CallException>(() => ShikiProbe.guarded("bad", 0), "SHK-R004");
    Require(ShikiProbe.guarded("ok", i + 1) == "ok");
    Require(ShikiProbe.ints([i])[0] == i);
});
GC.Collect();
Require(copy.SequenceEqual([long.MinValue, 0, long.MaxValue]));
Require(corrected.SequenceEqual([1.0, 2.25]) && samples.SequenceEqual([1.25, 2.5]));
Console.WriteLine("ABI OK");

[System.Runtime.InteropServices.UnmanagedFunctionPointer(System.Runtime.InteropServices.CallingConvention.Cdecl)]
delegate byte Abi(uint version, uint pointerSize, uint bufferSize);
