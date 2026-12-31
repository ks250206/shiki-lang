pub fn vlq(text: &str) -> Vec<Vec<i64>> {
    let digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut segments = vec![];
    for segment in text.split([',', ';']).filter(|s| !s.is_empty()) {
        let mut values = vec![];
        let (mut value, mut shift) = (0i64, 0);
        for c in segment.chars() {
            let d = digits.find(c).unwrap() as i64;
            value += (d & 31) << shift;
            if d & 32 == 0 {
                values.push(if value & 1 == 1 {
                    -(value >> 1)
                } else {
                    value >> 1
                });
                value = 0;
                shift = 0;
            } else {
                shift += 5;
            }
        }
        segments.push(values);
    }
    segments
}
