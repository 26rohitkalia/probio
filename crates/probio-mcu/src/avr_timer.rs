//! The timers of an AVR: Timer0 and Timer2 count to 255 and the others to 65535. Their modes are the
//! same. Timer4 of an ATmega32U4 is of another kind.

/// Flags in `TIFRn`.
pub(crate) const OVERFLOW: u8 = 1;
const MATCH: [u8; 3] = [1 << 1, 1 << 2, 1 << 3];
const CAPTURE: u8 = 1 << 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Normal,
    /// Back to 0 after the top.
    Clear,
    Fast,
    /// Up to the top and down again.
    Phase,
}

/// What its registers ask of a timer.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Setup {
    prescale: u32,
    mode: Mode,
    top: u32,
    /// The top is the first compare value, or the capture register.
    top_flag: u8,
    max: u32,
    compare: [u32; 3],
    /// What a match does to the pin: nothing, toggle, clear, set.
    action: [u8; 3],
}

impl Setup {
    /// Timer0 (`second` false) or Timer2.
    pub fn narrow(control: [u8; 2], compare: [u8; 2], second: bool) -> Self {
        let clock = usize::from(control[1] & 7);
        let compare = compare.map(u32::from);
        let (mode, top) = match (control[0] & 3) | (control[1] & 8) >> 1 {
            1 => (Mode::Phase, 0xFF),
            2 => (Mode::Clear, compare[0]),
            3 => (Mode::Fast, 0xFF),
            5 => (Mode::Phase, compare[0]),
            7 => (Mode::Fast, compare[0]),
            _ => (Mode::Normal, 0xFF),
        };
        Self {
            prescale: if second {
                [0, 1, 8, 32, 64, 128, 256, 1024][clock]
            } else {
                [0, 1, 8, 64, 256, 1024, 0, 0][clock]
            },
            mode,
            top,
            top_flag: 0,
            max: 0xFF,
            compare: [compare[0], compare[1], NEVER],
            action: actions(control[0] & 0xF0),
        }
    }

    /// Timer1, and on bigger chips Timer3 to Timer5. The third compare value is only on those.
    pub fn wide(control: [u8; 2], compare: [Option<u16>; 3], capture: u16) -> Self {
        let compare = compare.map(|c| c.map_or(NEVER, u32::from));
        let capture = u32::from(capture);
        let (mode, top) = match (control[0] & 3) | (control[1] & 0x18) >> 1 {
            1 => (Mode::Phase, 0xFF),
            2 => (Mode::Phase, 0x1FF),
            3 => (Mode::Phase, 0x3FF),
            4 => (Mode::Clear, compare[0]),
            5 => (Mode::Fast, 0xFF),
            6 => (Mode::Fast, 0x1FF),
            7 => (Mode::Fast, 0x3FF),
            8 | 10 => (Mode::Phase, capture),
            9 | 11 => (Mode::Phase, compare[0]),
            12 => (Mode::Clear, capture),
            14 => (Mode::Fast, capture),
            15 => (Mode::Fast, compare[0]),
            _ => (Mode::Normal, 0xFFFF),
        };
        let by_capture = matches!(
            (control[0] & 3) | (control[1] & 0x18) >> 1,
            8 | 10 | 12 | 14
        );
        Self {
            prescale: [0, 1, 8, 64, 256, 1024, 0, 0][usize::from(control[1] & 7)],
            mode,
            top,
            top_flag: if by_capture { CAPTURE } else { 0 },
            max: 0xFFFF,
            compare,
            action: actions(control[0]),
        }
    }

    /// Timer4 of an ATmega32U4: its three outputs, and the value it counts to.
    pub fn fourth(control: [u8; 4], compare: [u16; 3], top: u16) -> Self {
        let [a, b, c, d] = control;
        let pwm = [a & 2 != 0, a & 1 != 0, c & 1 != 0];
        let mode = match (pwm.contains(&true), d & 3) {
            (false, _) => Mode::Normal,
            (true, 0) => Mode::Fast,
            _ => Mode::Phase,
        };
        let mut action = [a >> 6 & 3, a >> 4 & 3, c >> 2 & 3];
        for (action, pwm) in action.iter_mut().zip(pwm) {
            // Here a one also drives the inverted pin.
            if pwm && *action == 1 {
                *action = 2;
            }
        }
        Self {
            prescale: match b & 15 {
                0 => 0,
                clock => 1 << (clock - 1),
            },
            mode,
            top: u32::from(top),
            top_flag: 0,
            max: 0x3FF,
            compare: compare.map(u32::from),
            action,
        }
    }

    fn is_pwm(&self) -> bool {
        matches!(self.mode, Mode::Fast | Mode::Phase)
    }
}

/// No count is as high.
const NEVER: u32 = u32::MAX;

const fn actions(control: u8) -> [u8; 3] {
    [control >> 6 & 3, control >> 4 & 3, control >> 2 & 3]
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Timer {
    pub setup: Setup,
    pub count: u32,
    waited: u32,
    down: bool,
    /// Pins that are switched and not computed from the count.
    held: [bool; 3],
}

impl Timer {
    /// Count, and return the flags that came up.
    pub fn tick(&mut self, cycles: u32) -> u8 {
        let s = self.setup;
        if s.prescale == 0 {
            return 0;
        }
        self.waited += cycles;
        let mut flags = 0;
        while self.waited >= s.prescale {
            self.waited -= s.prescale;
            flags |= self.count_once(&s);
        }
        flags
    }

    fn count_once(&mut self, s: &Setup) -> u8 {
        let mut flags = 0;
        if s.mode == Mode::Phase {
            if self.count >= s.top {
                self.down = true;
            }
            if self.down {
                self.count = self.count.saturating_sub(1).min(s.top);
                if self.count == 0 {
                    self.down = false;
                    flags |= OVERFLOW;
                }
            } else {
                self.count += 1;
            }
        } else if self.count == s.top {
            self.count = 0;
            if s.mode != Mode::Clear || s.top == s.max {
                flags |= OVERFLOW;
            }
        } else if self.count >= s.max {
            // The top was moved below the count: it goes all the way round.
            self.count = 0;
            flags |= OVERFLOW;
        } else {
            self.count += 1;
        }
        if self.count == s.top {
            flags |= s.top_flag;
        }
        for side in 0..3 {
            if self.count == s.compare[side] {
                flags |= MATCH[side];
                match s.action[side] {
                    1 => self.held[side] = !self.held[side],
                    2 if !s.is_pwm() => self.held[side] = false,
                    3 if !s.is_pwm() => self.held[side] = true,
                    _ => {}
                }
            }
        }
        flags
    }

    /// What the timer puts on one of its pins, if it has taken it over.
    pub fn output(&self, side: usize) -> Option<bool> {
        let s = &self.setup;
        let on = match s.mode {
            Mode::Fast => self.count <= s.compare[side],
            // Equal to the top it stays on all the time.
            _ => self.count < s.compare[side] || s.compare[side] >= s.top,
        };
        match (s.action[side], s.is_pwm()) {
            (0, _) => None,
            // Only the first pin can toggle in PWM, and only if it sets the top.
            (1, true) => (side == 0 && s.top == s.compare[0]).then_some(self.held[0]),
            (2, true) => Some(on),
            (3, true) => Some(!on),
            _ => Some(self.held[side]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cycles from one overflow to the next, and how many of them the first pin is on.
    fn measure(setup: Setup) -> (u32, u32) {
        let mut timer = Timer {
            setup,
            ..Timer::default()
        };
        while timer.tick(1) & OVERFLOW == 0 {}
        let (mut period, mut on) = (0, 0);
        loop {
            period += 1;
            on += u32::from(timer.output(0) == Some(true));
            if timer.tick(1) & OVERFLOW != 0 {
                return (period, on);
            }
        }
    }

    #[test]
    fn periods_and_duties_are_those_of_the_datasheet() {
        // Arduino's analogWrite: Timer0 fast at 256 counts, Timer1 and Timer2 up and down in 510.
        assert_eq!(measure(Setup::narrow([0x83, 1], [63, 0], false)), (256, 64));
        assert_eq!(measure(Setup::narrow([0x81, 1], [64, 0], true)), (510, 127));
        assert_eq!(
            measure(Setup::wide([0x81, 1], [Some(64), Some(0), None], 0)),
            (510, 127)
        );
        // Always on and always off.
        assert_eq!(
            measure(Setup::narrow([0x81, 1], [255, 0], true)),
            (510, 510)
        );
        assert_eq!(measure(Setup::narrow([0x81, 1], [0, 0], true)), (510, 0));
        // Servos: Timer1 up to its capture register, divided by 8.
        assert_eq!(
            measure(Setup::wide(
                [0x82, 0x1A],
                [Some(2999), Some(0), None],
                39_999
            )),
            (320_000, 24_000)
        );
        assert_eq!(measure(Setup::narrow([0, 5], [0, 0], false)).0, 256 * 1024);
        assert_eq!(measure(Setup::narrow([0, 5], [0, 0], true)).0, 256 * 128);
    }

    #[test]
    fn a_match_that_clears_is_no_overflow() {
        let mut timer = Timer {
            setup: Setup::narrow([0x42, 1], [99, 0], false),
            ..Timer::default()
        };
        let (mut matches, mut edges, mut before) = (0, 0, None);
        for _ in 0..1000 {
            let flags = timer.tick(1);
            assert_eq!(flags & OVERFLOW, 0);
            matches += u32::from(flags & MATCH[0] != 0);
            edges += u32::from(before.is_some() && before != timer.output(0));
            before = timer.output(0);
        }
        assert_eq!((matches, edges), (10, 10));
    }
}
