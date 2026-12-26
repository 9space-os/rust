// SPDX-License-Identifier: MIT
//! input::Order on any system (p9win itself is only for 9front):
//!     rustc --edition 2021 --test plan9/p9win/tests/order.rs -o /tmp/order && /tmp/order

#[path = "../src/input.rs"]
#[allow(dead_code)]
mod input;
#[path = "../src/keys.rs"]
#[allow(dead_code)]
mod keys;

use input::Input::{self, Char};
use input::Order;
use std::time::{Duration, Instant};

const CTL: char = '\u{f017}';
const DOWN: char = '\u{f800}';

fn keys(s: &[char]) -> Input {
    Input::Keys(s.to_vec())
}

/// all of it at once
fn run(inputs: &[Input]) -> Vec<Input> {
    let (mut o, now) = (Order::default(), Instant::now());
    inputs.iter().flat_map(|i| o.feed(i.clone(), now)).collect()
}

#[test]
fn a_letter_let_go_before_its_character() {
    let want = [keys(&['q']), Char('q'), keys(&[])];
    assert_eq!(run(&[keys(&['q']), keys(&[]), Char('q')]), want);
    assert_eq!(run(&want), want);
}

#[test]
fn two_letters_before_their_characters() {
    assert_eq!(
        run(&[keys(&['a']), keys(&[]), keys(&['b']), Char('a'), Char('b'), keys(&[])]),
        [keys(&['a']), Char('a'), keys(&[]), keys(&['b']), Char('b'), keys(&[])]
    );
}

#[test]
fn a_key_without_text_acts_once() {
    for key in ['\t', '\n', DOWN] {
        assert_eq!(run(&[keys(&[key]), Char(key), keys(&[])]), [keys(&[key]), keys(&[])]);
        assert_eq!(run(&[keys(&[key]), keys(&[]), Char(key)]), [keys(&[key]), keys(&[])]);
        // twice pressed, both characters late
        let twice = [keys(&[key]), keys(&[]), keys(&[key]), keys(&[])];
        let mut late = twice.to_vec();
        late.extend([Char(key), Char(key)]);
        assert_eq!(run(&late), twice);
        // held: the ones after the first are its repeats
        assert_eq!(run(&[keys(&[key]), Char(key), Char(key)]), [keys(&[key]), Char(key)]);
    }
}

#[test]
fn a_character_without_a_key() {
    for c in ['\t', 'x', '\u{e4}'] {
        assert_eq!(run(&[Char(c)]), [Char(c)]);
    }
}

#[test]
fn a_control_character_too_late() {
    let (mut o, t) = (Order::default(), Instant::now());
    assert_eq!(o.feed(keys(&[CTL]), t), [keys(&[CTL])]);
    assert_eq!(o.until(), None);
    assert_eq!(o.feed(keys(&[CTL, 'v']), t), [keys(&[CTL, 'v'])]);
    assert_eq!(o.feed(keys(&[CTL]), t), []);
    let t = o.until().unwrap();
    assert_eq!(o.expire(t), [keys(&[CTL])]);
    assert_eq!(o.until(), None);
    assert_eq!(o.feed(Char('\u{16}'), t), []);
    // much later it is one of its own
    assert_eq!(o.feed(keys(&[CTL, 'v']), t), [keys(&[CTL, 'v'])]);
    let t = o.until().unwrap();
    assert_eq!(o.expire(t), []);
    let t = t + Duration::from_secs(60);
    assert_eq!(o.feed(Char('\u{16}'), t), [Char('\u{16}')]);
}

#[test]
fn ctl_v_in_time() {
    assert_eq!(
        run(&[keys(&[CTL]), keys(&[CTL, 'v']), keys(&[CTL]), keys(&[]), Char('\u{16}')]),
        [keys(&[CTL]), keys(&[CTL, 'v']), Char('\u{16}'), keys(&[CTL]), keys(&[])]
    );
}

#[test]
fn a_letter_without_its_character_then_tab() {
    assert_eq!(
        run(&[keys(&['q']), keys(&[]), keys(&['\t']), Char('\t')]),
        [keys(&['q']), keys(&[]), keys(&['\t'])]
    );
}
