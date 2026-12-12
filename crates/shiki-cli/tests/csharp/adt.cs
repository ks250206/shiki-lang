using System;
using static ShikiObservations;

var row = new Reading(new Station(5), "星\0🦉", new Option<double>.Some(2.5));
var absent = row with { value = new Option<double>.None() };
var report = new Report.Observed([row, absent]);
var copy = (Report.Observed)relay(report);
if (copy.Item0[0] != row || copy.Item0[1] != absent || copy.Item0 == report.Item0)
    throw new Exception("Expected independent records");
if (relay(new Report.Pending()) != new Report.Pending() ||
    relay(new Report.Rejected(long.MinValue, "☔")) != new Report.Rejected(long.MinValue, "☔"))
    throw new Exception("Unexpected variant");
if (review([row]) != new Result<Reading, string>.Ok(row) ||
    review([]) != new Result<Reading, string>.Err("no readings"))
    throw new Exception("Unexpected domain result");
foreach (var value in new Option<Result<Report, string>>[] {
    new Option<Result<Report, string>>.None(),
    new Option<Result<Report, string>>.Some(new Result<Report, string>.Ok(new Report.Pending())),
    new Option<Result<Report, string>>.Some(new Result<Report, string>.Err("bad"))
})
    if (forward(value) != value) throw new Exception("Nested result");
foreach (var invalid in new Reading[][] {
    [row with { station = new Station(-1) }], [row with { label = "" }], [row, row, row]
})
{
    try { review(invalid); throw new Exception("Contract skipped"); }
    catch (CallException ex) when (ex.Message.Contains("SHK-R004")) { }
}
try { relay(new Report.Observed([null!])); throw new Exception("Missing record"); }
catch (ArgumentNullException) { }
try { review([row with { label = "\ud800" }]); throw new Exception("Invalid UTF16"); }
catch (System.Text.EncoderFallbackException) { }
if (review([row]) != new Result<Reading, string>.Ok(row)) throw new Exception("Recovery");
Console.WriteLine("records OK");
