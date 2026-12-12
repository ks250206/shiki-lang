use observations::api::{Reading, Report, Station, forward, relay, review};

fn main() {
    let row = Reading {
        station: Station { value: 5 },
        label: "星\0🦉".into(),
        value: Some(2.5),
    };
    assert_eq!(review(vec![row.clone()]).unwrap(), Ok(row.clone()));
    assert_eq!(review(vec![]).unwrap(), Err("no readings".into()));
    let report = Report::Observed(vec![
        row.clone(),
        Reading {
            value: None,
            ..row.clone()
        },
    ]);
    for case in [
        Report::Pending,
        Report::Rejected(i64::MIN, "☔".into()),
        report,
    ] {
        assert_eq!(relay(case.clone()).unwrap(), case);
        let nested = Some(Ok(case));
        assert_eq!(forward(nested.clone()).unwrap(), nested);
    }
    assert_eq!(forward(None).unwrap(), None);
    for rows in [
        vec![Reading {
            station: Station { value: -1 },
            ..row.clone()
        }],
        vec![Reading {
            label: String::new(),
            ..row.clone()
        }],
        vec![row.clone(); 3],
    ] {
        assert!(review(rows).unwrap_err().contains("SHK-R004"));
    }
    assert_eq!(review(vec![row.clone()]).unwrap(), Ok(row));
}
