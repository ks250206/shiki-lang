from dataclasses import is_dataclass, replace
import numpy as np
import observations as obs

row = obs.Reading(obs.Station(5), "星\0🦉", obs.Some(float(np.mean([2.0, 3.0]))))
assert is_dataclass(row)
assert obs.review([row]) == obs.Ok(row)
assert obs.review([]) == obs.Err("no readings")
rows = [row, replace(row, value=None)]
report = obs.Report.Observed(rows)
assert obs.relay(report) == report
assert obs.relay(obs.Report.Pending()) == obs.Report.Pending()
assert obs.relay(obs.Report.Rejected(-(1 << 63), "☔")) == obs.Report.Rejected(-(1 << 63), "☔")
for value in (None, obs.Some(obs.Ok(report)), obs.Some(obs.Err("bad"))):
    assert obs.forward(value) == value
for invalid in ([replace(row, station=obs.Station(-1))], [replace(row, label="")], [row] * 3):
    try:
        obs.review(invalid)
        raise AssertionError("constructor or precondition was skipped")
    except RuntimeError as error:
        assert "SHK-R004" in str(error)
for invalid in (obs.Report("unknown", ()), obs.Report.Observed([replace(row, value=1)]),
                obs.Report.Rejected(1 << 63, "overflow"), "wrong class"):
    try:
        obs.relay(invalid)
        raise AssertionError("wrong type accepted")
    except TypeError:
        pass
assert obs.relay(report) == report
