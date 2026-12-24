//! Direction B: imports the Shiki interface `ledger` and exports `audit`.
wit_bindgen::generate!({ path: "../../wit", world: "auditor" });

use acme::lab::ledger::{self, Entry, Marks, Order};
use exports::acme::lab::audit::Guest;

struct Audit;
export!(Audit);

fn entries() -> Vec<Entry> {
    [
        ("rent", -900, Marks::CHECKED),
        ("給与🌙", i64::from(u32::MAX), Marks::empty()),
        ("rent", -50, Marks::DISPUTED),
        ("food", 0, Marks::empty()),
        ("rent", 25, Marks::CHECKED),
    ]
    .map(|(account, amount, marks)| Entry {
        account: account.into(),
        amount,
        marks,
    })
    .into()
}

impl Guest for Audit {
    fn settle() -> Vec<String> {
        let balances = ledger::settle(&entries(), Order::ByTotal).unwrap();
        let line = |b: ledger::Balance| {
            format!(
                "{} {} {:?} {:?}",
                b.account,
                b.total,
                b.history,
                b.marks.bits()
            )
        };
        balances.into_iter().map(line).collect()
    }

    fn verify() -> Result<u32, String> {
        let mut checks = 0;
        let mut check = |name: &str, ok: bool| {
            checks += 1;
            if ok { Ok(()) } else { Err(name.to_owned()) }
        };
        let names = |order| {
            let balances = ledger::settle(&entries(), order).unwrap();
            balances.into_iter().map(|b| b.account).collect::<Vec<_>>()
        };
        check(
            "by-name",
            names(Order::ByName) == ["food", "rent", "給与🌙"],
        )?;
        check("first", names(Order::First(1)) == ["rent"])?;
        check(
            "empty",
            ledger::settle(&[], Order::ByName).unwrap().is_empty(),
        )?;
        let mut closed = entries();
        closed[1].marks |= Marks::CLOSED;
        let error = ledger::settle(&closed, Order::ByName).unwrap_err();
        check("closed", error == "closed: 給与🌙")?;
        check("mean", ledger::mean(&[1.5, -2.0, 5.0]) == Some(1.5))?;
        check("mean of nothing", ledger::mean(&[]).is_none())?;
        Ok(checks)
    }

    fn repeat(rounds: u32) -> i64 {
        let entries = entries();
        let total = |_| {
            let balances = ledger::settle(&entries, Order::ByName).unwrap();
            balances.iter().map(|b| b.total).sum::<i64>()
        };
        (0..rounds).map(total).sum()
    }
}
