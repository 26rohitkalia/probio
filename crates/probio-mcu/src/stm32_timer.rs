//! The timers that all STM32 chips have in common: counting, PWM with its opposite outputs and
//! their dead time, capturing the time of an edge, and counting the steps of an encoder.

const UPDATE: u32 = 1;

#[derive(Debug, Clone, Default)]
pub(crate) struct Timer {
    pub control: [u32; 3],
    pub enable: u32,
    pub status: u32,
    /// What happened, as in `status`, since someone looked. Starts converters and transfers.
    pub happened: u32,
    /// How many clocks of the processor make one of the timer.
    pub divider: u32,
    max: u32,
    modes: [u32; 2],
    outputs: u32,
    count: u32,
    /// As written, and as in use: some only change when a period ends.
    prescale: [u32; 2],
    top: [u32; 2],
    compare: [[u32; 4]; 2],
    repeat: [u32; 2],
    main_output: u32,
    /// Clocks of the processor, then those of the timer, that did not make a step yet.
    passed: u32,
    waited: u32,
    down: bool,
    held: [bool; 4],
    /// Levels at the inputs of the first two channels.
    levels: [bool; 2],
    /// The signal of a channel when its outputs last changed, and how long both stay off.
    was: [bool; 4],
    dead: [u32; 4],
}

impl Timer {
    pub fn new(max: u32) -> Self {
        Self {
            max,
            top: [max; 2],
            divider: 1,
            ..Self::default()
        }
    }

    const fn setting(&self, channel: usize) -> u32 {
        self.modes[channel / 2] >> (8 * (channel % 2)) & 0xFF
    }

    /// Bits of a channel: on, inverted, and the same for its opposite output.
    const fn switches(&self, channel: usize) -> u32 {
        self.outputs >> (4 * channel) & 0xF
    }

    const fn slave_mode(&self) -> u32 {
        self.control[2] & 7
    }

    /// It counts by itself, not the edges at a pin.
    pub const fn runs(&self) -> bool {
        self.control[0] & 1 != 0 && !matches!(self.slave_mode(), 1..=3 | 7)
    }

    /// It is driven by another timer, which is not simulated.
    pub const fn follows_another(&self) -> bool {
        self.slave_mode() >= 4 && self.control[2] >> 4 & 7 < 4
    }

    /// Steps in which nothing but the count changes.
    fn free_steps(&self) -> u32 {
        let (count, top) = (self.count, self.top[1]);
        if count >= top || self.control[0] & 1 << 3 != 0 {
            return 0;
        }
        let compare = self.compare[1].iter();
        if self.goes_down() {
            // On its way down a signal changes one step after the count was that of the channel.
            let next = compare.filter(|c| **c > 0 && **c <= count);
            let next = next.map(|c| if *c < count { *c } else { c - 1 });
            let next = next.fold(0, u32::max);
            count.saturating_sub(next + 1)
        } else {
            compare.filter(|c| **c > count).fold(top, |a, c| a.min(*c)) - count - 1
        }
    }

    const fn goes_down(&self) -> bool {
        if matches!(self.control[0] >> 5 & 3, 0) {
            self.control[0] & 1 << 4 != 0
        } else {
            self.down || self.count == 0
        }
    }

    /// For so many clocks of the processor nothing happens but that it counts.
    pub fn quiet_for(&self) -> u32 {
        let far = 1 << 24;
        if !self.runs() || self.top[1] == 0 {
            return far;
        }
        let steps = u64::from(self.free_steps()) + 1;
        let clocks = (steps * u64::from(self.prescale[1] + 1)).saturating_sub(self.waited.into());
        let clocks = self
            .dead
            .iter()
            .filter(|d| **d > 0)
            .fold(clocks, |a, d| a.min(u64::from(*d)));
        let cycles = (clocks * u64::from(self.divider)).saturating_sub(self.passed.into());
        u32::try_from(cycles.clamp(1, far.into())).unwrap_or(far)
    }

    pub fn tick(&mut self, cycles: u32) {
        self.passed += cycles;
        let clocks = self.passed / self.divider;
        self.passed %= self.divider;
        for dead in &mut self.dead {
            *dead = dead.saturating_sub(clocks);
        }
        self.waited += clocks;
        let mut steps = self.waited / (self.prescale[1] + 1);
        self.waited %= self.prescale[1] + 1;
        // With a top of 0 it stands still.
        while steps > 0 && self.control[0] & 1 != 0 && self.top[1] != 0 {
            let free = self.free_steps().min(steps);
            if free > 0 {
                if self.goes_down() {
                    self.count -= free;
                } else {
                    self.count += free;
                }
                steps -= free;
                continue;
            }
            self.count_once();
            steps -= 1;
        }
        self.watch_outputs();
    }

    fn count_once(&mut self) {
        let up_and_down = self.control[0] >> 5 & 3 != 0;
        let top = self.top[1];
        let mut wrapped = false;
        if up_and_down {
            if self.count >= top {
                self.down = true;
            } else if self.count == 0 {
                self.down = false;
            }
        } else {
            self.down = self.control[0] & 1 << 4 != 0;
        }
        if self.down {
            if self.count == 0 {
                self.count = top;
                wrapped = true;
            } else {
                self.count -= 1;
                wrapped = up_and_down && self.count == 0;
            }
        } else if self.count >= top {
            self.count = 0;
            wrapped = true;
        } else {
            self.count = self.count.wrapping_add(1);
            wrapped |= up_and_down && self.count == top;
        }
        if wrapped {
            if self.repeat[1] > 0 {
                self.repeat[1] -= 1;
            } else {
                self.update(true);
                if self.control[0] & 1 << 3 != 0 {
                    self.control[0] &= !1; // One pulse only.
                }
            }
        }
        for channel in 0..4 {
            // A channel that captures compares nothing.
            if self.count == self.compare[1][channel] && matches!(self.setting(channel) & 3, 0) {
                self.tell(1 << (channel + 1));
                match self.setting(channel) >> 4 & 7 {
                    1 => self.held[channel] = true,
                    2 => self.held[channel] = false,
                    3 => self.held[channel] = !self.held[channel],
                    _ => {}
                }
            }
        }
    }

    fn tell(&mut self, what: u32) {
        self.status |= what;
        self.happened |= what;
    }

    /// The end of a period, where new settings come into use.
    fn update(&mut self, tells: bool) {
        if self.control[0] & 2 != 0 {
            return;
        }
        self.prescale[1] = self.prescale[0];
        self.top[1] = self.top[0];
        self.repeat[1] = self.repeat[0];
        self.compare[1] = self.compare[0];
        if tells {
            self.tell(UPDATE);
        }
    }

    /// An edge at the input of a channel.
    pub fn edge(&mut self, channel: usize, high: bool) {
        if channel < 2 {
            self.levels[channel] = high;
        }
        for to in [channel, channel ^ 1] {
            let from = if to == channel { 1 } else { 2 };
            let switches = self.switches(to);
            if self.setting(to) & 3 == from && switches & 1 != 0 && wants(switches, high) {
                self.compare[0][to] = self.count;
                self.compare[1][to] = self.count;
                // It says so if the last one was not read.
                self.status |= (self.status >> (to + 1) & 1) << (to + 9);
                self.tell(1 << (to + 1));
            }
        }
        if self.control[0] & 1 == 0 || channel > 1 {
            return;
        }
        let chosen = match self.control[2] >> 4 & 7 {
            4 => channel == 0,
            5 => channel == 0 && wants(self.switches(0), high),
            6 => channel == 1 && wants(self.switches(1), high),
            _ => false,
        };
        match self.slave_mode() {
            mode @ 1..=3 => {
                let follows = [mode & 2 != 0, mode & 1 != 0][channel];
                let turned = |n: usize| self.levels[n] != (self.switches(n) & 2 != 0);
                if follows {
                    // The first leads when it goes on: up.
                    self.step(turned(0) != turned(1), channel);
                }
            }
            4 if chosen => {
                self.count = 0;
                self.waited = 0;
                self.update(self.control[0] & 1 << 2 == 0);
            }
            7 if chosen => self.count_once(),
            _ => {}
        }
        self.watch_outputs();
    }

    /// A step of an encoder.
    fn step(&mut self, differ: bool, channel: usize) {
        let up = differ == (channel == 0);
        let top = self.top[1];
        self.control[0] = self.control[0] & !(1 << 4) | u32::from(!up) << 4;
        let wraps = self.count == if up { top } else { 0 };
        self.count = match (up, wraps) {
            (true, true) => 0,
            (true, false) => self.count + 1,
            (false, true) => top,
            (false, false) => self.count - 1,
        };
        if wraps {
            self.update(true);
        }
    }

    /// The signal of a channel, before it is inverted.
    fn signal(&self, channel: usize) -> bool {
        let compare = self.compare[1][channel];
        match self.setting(channel) >> 4 & 7 {
            4 => false,
            5 => true,
            6 => self.count < compare,
            7 => self.count >= compare,
            _ => self.held[channel],
        }
    }

    /// Two switches of a half bridge are never on together: both wait a little.
    fn watch_outputs(&mut self) {
        let code = self.main_output & 0xFF;
        if code == 0 || self.outputs & 0x444 == 0 {
            return;
        }
        let steps = match code >> 5 {
            0..=3 => code,
            4 | 5 => (64 + (code & 0x3F)) * 2,
            6 => (32 + (code & 0x1F)) * 8,
            _ => (32 + (code & 0x1F)) * 16,
        } << (self.control[0] >> 8 & 3).min(2);
        for channel in 0..3 {
            let now = self.signal(channel);
            if now != self.was[channel] {
                self.was[channel] = now;
                self.dead[channel] = steps;
            }
        }
    }

    /// The level on the pin of a channel. `guarded` timers have a switch for all their outputs.
    pub fn output(&self, channel: usize, guarded: bool) -> Option<bool> {
        let switches = self.switches(channel);
        if switches & 1 == 0
            || guarded && self.main_output & 1 << 15 == 0
            || self.setting(channel) & 3 != 0
        {
            return None;
        }
        let on = self.signal(channel) && (switches & 4 == 0 || self.dead[channel] == 0);
        Some(on != (switches & 2 != 0))
    }

    /// The level on the pin that does the opposite of a channel.
    pub fn opposite(&self, channel: usize) -> Option<bool> {
        let switches = self.switches(channel);
        if switches & 4 == 0 || self.main_output & 1 << 15 == 0 {
            return None;
        }
        let on = if switches & 1 == 0 {
            self.signal(channel)
        } else {
            !self.signal(channel) && self.dead[channel] == 0
        };
        Some(on != (switches & 8 != 0))
    }

    /// What it tells others: that it starts again, or the signal of a channel.
    pub const fn trigger(&self, happened: u32) -> bool {
        match self.control[1] >> 4 & 7 {
            2 => happened & 1 != 0,
            3 => happened & 2 != 0,
            n @ 4..=7 => happened >> (n - 3) & 1 != 0,
            _ => false,
        }
    }

    pub fn read(&mut self, offset: u32) -> u32 {
        match offset {
            0x00..=0x08 => self.control[(offset / 4) as usize],
            0x0C => self.enable,
            0x10 => self.status,
            0x18 | 0x1C => self.modes[(offset / 4 - 6) as usize],
            0x20 => self.outputs,
            0x24 => self.count,
            0x28 => self.prescale[0],
            0x2C => self.top[0],
            0x30 => self.repeat[0],
            0x34..=0x40 => {
                let channel = (offset / 4 - 13) as usize;
                if self.setting(channel) & 3 != 0 {
                    self.status &= !(1 << (channel + 1));
                }
                self.compare[0][channel]
            }
            0x44 => self.main_output,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, val: u32) {
        match offset {
            0x00..=0x08 => self.control[(offset / 4) as usize] = val,
            0x0C => self.enable = val,
            0x10 => self.status &= val,
            0x14 => {
                if val & 0x1E != 0 {
                    self.tell(val & 0x1E);
                }
                if val & 1 != 0 {
                    self.count = 0;
                    self.waited = 0;
                    self.update(self.control[0] & 1 << 2 == 0);
                }
            }
            0x18 | 0x1C => {
                self.modes[(offset / 4 - 6) as usize] = val;
                self.take_over();
            }
            0x20 => self.outputs = val,
            0x24 => self.count = val & self.max,
            0x28 => self.prescale[0] = val & 0xFFFF,
            0x2C => {
                self.top[0] = val & self.max;
                self.take_over();
            }
            0x30 => self.repeat[0] = val & 0xFF,
            0x34..=0x40 => {
                self.compare[0][(offset / 4 - 13) as usize] = val & self.max;
                self.take_over();
            }
            0x44 => self.main_output = val,
            _ => {}
        }
        self.watch_outputs();
    }

    /// Settings that are in use at once, unless the program chose to have them wait for the end of
    /// the period.
    fn take_over(&mut self) {
        if self.control[0] & 1 << 7 == 0 {
            self.top[1] = self.top[0];
        }
        for channel in 0..4 {
            if self.setting(channel) & 1 << 3 == 0 {
                self.compare[1][channel] = self.compare[0][channel];
            }
        }
    }
}

/// Whether an input with these switches reacts to that edge.
const fn wants(switches: u32, high: bool) -> bool {
    match switches >> 1 & 5 {
        0 => high,
        1 => !high,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pwm(top: u32, compare: u32) -> Timer {
        let mut t = Timer::new(0xFFFF);
        t.write(0x2C, top);
        t.write(0x34, compare);
        t.write(0x18, 0x68);
        t.write(0x14, 1);
        t.write(0x20, 1);
        t.write(0x00, 0x81);
        t
    }

    #[test]
    fn the_quiet_time_ends_where_something_happens() {
        for (direction, scale) in [(0, 0), (0x10, 3), (0x20, 0), (0x60, 7)] {
            let mut slow = pwm(99, 30);
            slow.write(0x28, scale);
            slow.write(0x14, 1);
            slow.write(0x00, 0x81 | direction);
            slow.divider = 2;
            let mut quick = slow.clone();
            let mut at = 0;
            let mut events = [Vec::new(), Vec::new()];
            for cycle in 1..=20_000 {
                let was = slow.output(0, false);
                slow.happened = 0;
                slow.tick(1);
                if slow.output(0, false) != was || slow.happened != 0 {
                    events[0].push((cycle, slow.happened, slow.output(0, false)));
                }
            }
            while at < 20_000 {
                let quiet = quick.quiet_for().min(20_000 - at);
                let was = quick.output(0, false);
                quick.happened = 0;
                quick.tick(quiet);
                at += quiet;
                if quick.output(0, false) != was || quick.happened != 0 {
                    events[1].push((at, quick.happened, quick.output(0, false)));
                }
            }
            assert!(events[0].len() > 5);
            assert_eq!(events[0], events[1], "{direction:x} {scale}");
        }
    }

    #[test]
    fn a_new_duty_waits_for_the_next_period() {
        let mut t = pwm(99, 30);
        t.tick(10);
        t.write(0x34, 60);
        t.tick(30);
        assert_eq!(t.output(0, false), Some(false));
        t.tick(100);
        assert_eq!(t.output(0, false), Some(true));
    }

    #[test]
    fn both_switches_of_a_half_bridge_are_off_for_the_dead_time() {
        let mut t = pwm(99, 50);
        t.write(0x20, 5);
        t.write(0x44, 1 << 15 | 7);
        let (mut on, mut other, mut neither) = (0, 0, 0);
        for _ in 0..200 {
            t.tick(1);
        }
        for _ in 0..1000 {
            t.tick(1);
            match (t.output(0, true), t.opposite(0)) {
                (Some(true), Some(false)) => on += 1,
                (Some(false), Some(true)) => other += 1,
                (Some(false), Some(false)) => neither += 1,
                both => panic!("{both:?}"),
            }
        }
        assert_eq!((on, other, neither), (430, 430, 140));
    }

    #[test]
    fn edges_are_timed_and_an_encoder_is_followed() {
        let mut t = Timer::new(0xFFFF);
        t.write(0x18, 1);
        t.write(0x20, 1);
        t.write(0x00, 1);
        t.tick(123);
        t.edge(0, true);
        assert_eq!((t.status, t.read(0x34), t.status), (2, 123, 0));
        t.edge(0, false);
        assert_eq!(t.status, 0);

        let mut t = Timer::new(0xFFFF);
        t.write(0x2C, 999);
        t.write(0x18, 0x101);
        t.write(0x08, 3);
        t.write(0x00, 1);
        for (channel, high) in [(0, true), (1, true), (0, false), (1, false)] {
            t.edge(channel, high);
        }
        assert_eq!(t.read(0x24), 4);
        for (channel, high) in [(1, true), (0, true), (1, false), (0, false)].repeat(2) {
            t.edge(channel, high);
        }
        assert_eq!((t.read(0x24), t.read(0) >> 4 & 1), (996, 1));
        t.tick(1000);
        assert_eq!(t.read(0x24), 996);
    }
}
