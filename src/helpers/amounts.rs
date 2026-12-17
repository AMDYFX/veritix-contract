pub fn is_positive(value: i128) -> bool {
    value > 0
}

pub fn clamp(value: i128, min: i128, max: i128) -> i128 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}
