//! Direction D: uses the resources of the Shiki interface `board`.
wit_bindgen::generate!({ path: "../../wit", world: "visitor" });

use acme::lab::board::{self, Counter, Log};
use exports::acme::lab::census::Guest;

struct Census;
export!(Census);

impl Guest for Census {
    fn tour() -> Vec<String> {
        let mut out = Vec::new();
        let log = Log::new();
        let north = Counter::new("north", 10, &log);
        let moon = Counter::new("月🌙", -3, &log);
        out.push(format!("add {} {}", north.add(5), north.add(5)));
        out.push(format!("total {}", board::total(&north, &moon)));
        out.push(format!("same {}", board::total(&north, &north)));
        let north = Counter::join(north, &moon);
        out.push(format!("join {}", north.add(0)));
        drop(moon);
        let (low, high) = Counter::split(north, 7).unwrap();
        out.push(format!("split {} {}", low.add(0), high.add(0)));
        out.push(format!("refused {}", Counter::split(low, 100).unwrap_err()));
        out.push(format!("finish {}", board::finish(high)));
        // A counter keeps its log alive after the log resource is gone.
        let late = Counter::new("late", 1, &log);
        out.extend(log.lines());
        drop(log);
        out.push(format!("late {}", late.add(1)));
        out
    }

    fn churn(rounds: u32) -> i64 {
        let log = Log::new();
        let total = (0..rounds)
            .map(|n| Counter::new("x", i64::from(n), &log).add(1))
            .sum::<i64>();
        total * 10 + i64::from(log.lines().len() as u32 == rounds)
    }
}
