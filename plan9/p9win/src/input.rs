// SPDX-License-Identifier: MIT
//! What a window's readers read, and the order of a key and its character.

use super::keys as k;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// what the readers read
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// the pointer at x y on the screen, buttons 1 2 4 (8 16: the wheel); resized:
    /// the window changed (look it up again)
    Mouse { x: i32, y: i32, buttons: u32, resized: bool },
    /// kbd(3)'s k and K: the keys down now (after one went down or up)
    Keys(Vec<char>),
    /// kbd(3)'s c: a character typed
    Char(char),
    /// a line of /dev/wctl: the window changed (place, current, hidden)
    Wctl(String),
    /// /dev/mouse ended: the window is gone
    Closed,
    /// the user asked to delete the window (wsys' close event: Window::ask_close)
    CloseRequested,
}

/// a key press waits this long for the character it types: longer only when
/// there is none (kbdfs' Alt sequences take the characters of their keys)
const CHARWAIT: Duration = Duration::from_millis(100);
/// a character later than this is not that of a key pressed before
const LATE: Duration = Duration::from_secs(5);

/// a key that types text (Tab, Enter, the arrows, ... do not)
pub fn types(r: char) -> bool {
    let n = r as u32;
    n >= 0x20 && n != k::DEL && !(k::KF..0xF900).contains(&n)
}

/// a key without a character of its own
fn modifier(r: char) -> bool {
    matches!(
        r as u32,
        k::SHIFT | k::CTL | k::ALT | k::ALTGR | k::MOD4 | k::CAPS | k::NUM
    )
}

/// is c, no text, what key gives: itself, or its control character
fn gives(key: char, c: char) -> bool {
    key == c || (key as u32) < 0x80 && (c as u32) == (key as u32 & 0x1f)
}

/// Keys and their characters in the order they belong together.
///
/// kbdfs(8) sends a key's k, then its character as a c of its own, from
/// another thread: under load the c comes late, also after the K of the key
/// let go. A program that took such a c for a key of its own acted twice
/// (Tab went two widgets on, ^V pasted twice). So: what comes after a key
/// that types waits for that key's character, not longer than CHARWAIT; the
/// character of a key that was pressed without it (Tab, Enter, an arrow; a
/// control character too late) is dropped, once: the ones after it are the
/// key's repeats.
#[derive(Default)]
pub struct Order {
    keys: Vec<char>,
    waiting: Option<(char, bool, Instant)>, // the key, with ctl, since
    behind: VecDeque<Input>,                // came after it (no Char)
    owed: VecDeque<(char, Instant)>,        // pressed, the character to come
}

impl Order {
    /// input came: what the program gets now
    pub fn feed(&mut self, input: Input, now: Instant) -> Vec<Input> {
        let mut out = Vec::new();
        let Input::Char(c) = input else {
            self.behind.push_back(input);
            self.drain(now, &mut out);
            return out;
        };
        self.owed.retain(|&(_, t)| now.saturating_duration_since(t) < LATE);
        loop {
            if !types(c) {
                if let Some(i) = self.owed.iter().position(|&(key, _)| gives(key, c)) {
                    self.owed.remove(i);
                    return out;
                }
            }
            match self.waiting {
                // not this key's (it has none): one's behind it
                Some((key, ..)) if !self.behind.is_empty() && !types(c) && !gives(key, c) => {
                    self.giveup(now, &mut out)
                }
                _ => break,
            }
        }
        self.waiting = None;
        out.push(input);
        self.drain(now, &mut out);
        out
    }

    /// until when a key waits for its character: expire then
    pub fn until(&self) -> Option<Instant> {
        self.waiting.map(|(.., t)| t + CHARWAIT)
    }

    /// the key's character did not come (until has passed): what came after
    /// the key. The key itself is pressed without a character.
    pub fn expire(&mut self, now: Instant) -> Vec<Input> {
        let mut out = Vec::new();
        self.giveup(now, &mut out);
        out
    }

    fn giveup(&mut self, now: Instant, out: &mut Vec<Input>) {
        if let Some((key, ctl, t)) = self.waiting.take() {
            if ctl {
                self.owed.push_back((key, t));
            }
        }
        self.drain(now, out);
    }

    fn drain(&mut self, now: Instant, out: &mut Vec<Input>) {
        while self.waiting.is_none() {
            let Some(input) = self.behind.pop_front() else { break };
            if let Input::Keys(keys) = &input {
                let ctl = keys.iter().any(|&key| key as u32 == k::CTL);
                for &key in keys.iter().filter(|key| !self.keys.contains(key)) {
                    if types(key) {
                        self.waiting = Some((key, ctl, now));
                    } else if !modifier(key) {
                        self.owed.push_back((key, now));
                    }
                }
                self.keys = keys.clone();
            }
            out.push(input);
        }
    }
}
