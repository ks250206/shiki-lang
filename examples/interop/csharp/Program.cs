using System;
using System.Linq;

double[] samples = [1.25, 2.5];
double[] corrected = ShikiCalibration.calibrate(samples, 0.25);
string label = ShikiCalibration.label("測定🧪");

try
{
    ShikiCalibration.ratio(1, 0);
    throw new Exception("Expected a failed precondition");
}
catch (ShikiCalibration.CallException ex) when (ex.Message.Contains("SHK-R004"))
{
    // The library remains usable after a contract failure.
}

if (ShikiCalibration.ratio(3, 2) != 1.5 || !corrected.SequenceEqual([1.0, 2.25]))
    throw new Exception("Unexpected calibration result");
Console.WriteLine(FormattableString.Invariant($"{label}: {corrected[0]}, {corrected[1]}"));
