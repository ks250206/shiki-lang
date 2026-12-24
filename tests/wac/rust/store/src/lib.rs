//! Direction C: the resource `bucket`, which the Shiki component imports.
wit_bindgen::generate!({ path: "../../wit", world: "store-library" });

use exports::acme::lab::store::{Bucket, BucketBorrow, Guest, GuestBucket};
use std::cell::{Cell, RefCell};

struct Store;
export!(Store);

thread_local! {
    static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static LIVE: Cell<u32> = const { Cell::new(0) };
}

fn event(text: String) {
    EVENTS.with_borrow_mut(|events| events.push(text));
}

struct Account {
    name: String,
    total: Cell<i64>,
}

impl Drop for Account {
    fn drop(&mut self) {
        LIVE.set(LIVE.get() - 1);
        event(format!("drop {} {}", self.name, self.total.get()));
    }
}

impl GuestBucket for Account {
    fn new(name: String) -> Self {
        LIVE.set(LIVE.get() + 1);
        event(format!("new {name}"));
        let total = Cell::new(0);
        Self { name, total }
    }

    fn name(&self) -> String {
        self.name.clone()
    }

    fn add(&self, amount: i64) -> i64 {
        self.total.set(self.total.get() + amount);
        self.total.get()
    }

    fn merge(target: Bucket, source: BucketBorrow<'_>) -> Bucket {
        let amount = source.get::<Self>().total.get();
        target.get::<Self>().add(amount);
        target
    }
}

impl Guest for Store {
    type Bucket = Account;

    fn open(name: String) -> Result<Bucket, String> {
        if name.is_empty() {
            return Err("no name".into());
        }
        Ok(Bucket::new(Account::new(name)))
    }

    fn close(bucket: Bucket) -> i64 {
        event("close".into());
        bucket.get::<Account>().total.get()
    }

    fn live() -> u32 {
        LIVE.get()
    }

    fn events() -> Vec<String> {
        EVENTS.take()
    }
}
