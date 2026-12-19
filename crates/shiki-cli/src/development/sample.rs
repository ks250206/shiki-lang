// Also compiled into native and WASI benchmark executables.
pub fn sample<E>(
    warmup: usize,
    fixed: usize,
    mut call: impl FnMut() -> Result<(), E>,
) -> Result<(usize, Vec<u64>), E> {
    for _ in 0..warmup {
        call()?;
    }
    let mut batch = |n| {
        let start = std::time::Instant::now();
        for _ in 0..n {
            call()?;
        }
        Ok(start.elapsed().as_nanos().max(1) as u64)
    };
    let mut n = fixed.max(1);
    // Grow gradually to avoid extrapolating from a single timer tick.
    if fixed == 0 {
        while n < 1_000_000 {
            let ns = batch(n)?;
            if ns >= 500_000 {
                break;
            }
            n = (n * (1_000_000 / ns as usize).clamp(2, 16)).min(1_000_000);
        }
    }
    let times = (0..10).map(|_| batch(n)).collect::<Result<_, E>>()?;
    Ok((n, times))
}
