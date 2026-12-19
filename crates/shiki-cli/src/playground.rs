//! The browser owns the event loop. Keep one pinned run in its isolated WASI
//! instance so no function or side effect needs replay on the next timer.
use super::{Project, load, report};
use std::{cell::RefCell, future::Future, pin::Pin};

type Run = Pin<Box<dyn Future<Output = bool>>>;
thread_local! {
    static ACTIVE: RefCell<Option<Run>> = const { RefCell::new(None) };
}

async fn run() -> bool {
    let file = "main.shiki";
    let mut sources = vec![(file.into(), String::new())];
    let result = async {
        let program = load(&Project::file(file), &mut sources, false)?;
        let checked = shiki_interpreter::check(&program)?;
        checked.run_playground().await
    }
    .await;
    if let Err(diagnostic) = result {
        let (path, source) = &sources[diagnostic.span.file];
        let _ = report(path, source, diagnostic, false);
        return false;
    }
    true
}

/// Nonnegative values are the next delay in milliseconds (zero yields one
/// event-loop turn). Negative values signal success (-1) or a diagnostic (-2).
#[unsafe(no_mangle)]
pub extern "C" fn shiki_run_poll() -> i32 {
    ACTIVE.with_borrow_mut(|active| {
        let job = active.get_or_insert_with(|| Box::pin(run()));
        match shiki_interpreter::poll_playground(job.as_mut()) {
            Err(delay) => delay.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32,
            Ok(success) => {
                *active = None;
                if success { -1 } else { -2 }
            }
        }
    })
}
