// SPDX-License-Identifier: MIT
//! Plan 9's runes for keys that are not characters (keyboard.h)

pub const KF: u32 = 0xF000;
pub const SPEC: u32 = 0xF800;
pub const HOME: u32 = KF | 0x0D;
pub const UP: u32 = KF | 0x0E;
pub const DOWN: u32 = SPEC;
pub const PGUP: u32 = KF | 0x0F;
pub const PRINT: u32 = KF | 0x10;
pub const LEFT: u32 = KF | 0x11;
pub const RIGHT: u32 = KF | 0x12;
pub const PGDOWN: u32 = KF | 0x13;
pub const INS: u32 = KF | 0x14;
pub const ALT: u32 = KF | 0x15;
pub const SHIFT: u32 = KF | 0x16;
pub const CTL: u32 = KF | 0x17;
pub const END: u32 = KF | 0x18;
pub const SCROLL: u32 = KF | 0x19;
pub const BREAK: u32 = SPEC | 0x61;
pub const CAPS: u32 = SPEC | 0x64;
pub const NUM: u32 = SPEC | 0x65;
pub const ALTGR: u32 = SPEC | 0x67;
pub const MOD4: u32 = SPEC | 0x68;
pub const BS: u32 = 0x08;
pub const DEL: u32 = 0x7f;
pub const ESC: u32 = 0x1b;
/// F1..F12: KF|1 ..
pub fn f(n: u32) -> u32 {
    KF | n
}
