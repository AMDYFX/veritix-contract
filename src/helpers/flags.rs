pub fn set_flag(current: u32, bit: u32, enabled: bool) -> u32 {
    if enabled {
        current | bit
    } else {
        current & !bit
    }
}

pub fn has_flag(current: u32, bit: u32) -> bool {
    (current & bit) == bit
}
