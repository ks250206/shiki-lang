// ABI v4 stores the u16 lane stride at the same displacement as Slot.len.
// Match the load width as well as the offset to keep length reads out.
pub fn stride_loads(clif: &str) -> usize {
    let offset = format!("+{}", shiki_rt::layout::LANE_WIDTH);
    clif.lines()
        .filter(|line| line.contains(" = uload16.i64 ") && line.trim_end().ends_with(&offset))
        .count()
}
