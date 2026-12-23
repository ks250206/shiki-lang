//! Direction A: the Rust side of `sensors`, which the Shiki component imports.
wit_bindgen::generate!({ path: "../../wit", world: "sensor-library" });

use acme::lab::types::{Channels, Query, Sample};
use exports::acme::lab::sensors::{Failure, Guest};

struct Sensors;
export!(Sensors);

fn samples() -> Vec<Sample> {
    let sample = |id, label: &str, level, on, counts: &[i64]| Sample {
        id,
        label: label.into(),
        level,
        on,
        counts: counts.into(),
    };
    vec![
        sample(
            0,
            "north",
            0.5,
            Channels::RED | Channels::BLUE,
            &[3, -1, 40],
        ),
        sample(
            1,
            "炉🌙",
            2.25,
            Channels::INFRARED,
            &[i64::MIN + 1, i64::MAX - 1],
        ),
        sample(2, "", 4.0, Channels::empty(), &[]),
    ]
}

impl Guest for Sensors {
    fn scale(value: i64, by: u8, up: bool) -> i64 {
        if up {
            value * i64::from(by)
        } else {
            value / i64::from(by)
        }
    }

    fn describe(name: String, on: Channels) -> String {
        let names: Vec<_> = on
            .iter_names()
            .map(|(name, _)| name.to_lowercase())
            .collect();
        format!("{name}[{}]", names.join("+"))
    }

    fn load(query: Query) -> Result<Vec<Sample>, Failure> {
        let mut all = samples();
        match query {
            Query::All => {}
            Query::Above(level) if level > 100.0 => return Err(Failure::Offline),
            Query::Above(level) => all.retain(|s| s.level > level),
            Query::Named(name) => {
                all.retain(|s| s.label == name);
                if all.is_empty() {
                    return Err(Failure::Unknown(name));
                }
            }
            Query::Between((low, high)) if high > 3 => return Err(Failure::Limit(high - low)),
            Query::Between((low, high)) => all.retain(|s| (low..high).contains(&s.id)),
        }
        Ok(all)
    }

    fn store(given: Vec<Sample>) -> Result<i64, Sample> {
        let mut sum = 0;
        for (mut new, old) in given.into_iter().zip(samples()) {
            let same = (new.id, &new.label, new.level, new.on)
                == (old.id, &old.label, old.level, old.on)
                && new.counts.len() == old.counts.len();
            if !same || new.counts.contains(&0) {
                new.label += "!";
                return Err(new);
            }
            sum += new.counts.iter().sum::<i64>();
        }
        Ok(sum)
    }
}
