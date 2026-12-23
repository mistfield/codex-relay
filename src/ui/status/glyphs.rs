//! Frame counts and private-use characters shared with the motion font builder.

pub const FRAMES: u32 = 36;
pub const POUR_FRAMES: u32 = 16;
pub const TURN_FRAMES: u32 = 32;
pub const CLOCK_SLOTS: u64 = 288;
pub const V4_STEP: u32 = FRAMES / 12;

pub fn moon(frame: u32) -> char {
    char::from_u32(0xea40 + frame).unwrap()
}

pub fn star(frame: u32) -> char {
    char::from_u32(0xea64 + frame).unwrap()
}

pub fn classic_moon(frame: u32) -> char {
    char::from_u32(0xe900 + frame / V4_STEP).unwrap()
}

pub fn clock(tick: u64) -> char {
    char::from_u32(0xe910 + (tick % CLOCK_SLOTS) as u32).unwrap()
}
