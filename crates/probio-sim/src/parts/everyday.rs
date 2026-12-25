//! Parts found on almost any board that are neither passive nor a chip.

use probio_core::value::parse_kicad_component_value;
use probio_kicad::library::{described_output_volts, volts_in};
use probio_kicad::{match_model, ComponentClass, ModelMatch, SchematicComponent};

use super::{above, find, node, Lines, Pin, Placed};

fn symbol(comp: &SchematicComponent) -> &str {
    comp.lib_id.rsplit(':').next().unwrap_or("")
}

fn library(comp: &SchematicComponent) -> &str {
    comp.lib_id.split(':').next().unwrap_or("")
}

/// The reference is these letters and a number.
fn numbered(comp: &SchematicComponent, letters: &str) -> bool {
    comp.part
        .strip_prefix(letters)
        .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit() || c == '?'))
}

pub(super) fn is_net_tie(comp: &SchematicComponent) -> bool {
    symbol(comp).starts_with("NetTie") || numbered(comp, "NT")
}

pub(super) fn is_fuse(comp: &SchematicComponent) -> bool {
    comp.pins.len() == 2
        && (numbered(comp, "F")
            || ["Fuse", "Polyfuse", "CircuitBreaker_1P"]
                .iter()
                .any(|s| symbol(comp).starts_with(s)))
}

/// Which pins each resistor of a pack, network or divider lies between. None: it is a plain one.
pub(crate) fn resistor_pairs(
    comp: &SchematicComponent,
    pins: &[Pin],
) -> Option<Vec<(usize, usize)>> {
    if pins.len() < 3 {
        return None;
    }
    let at = |name: &str| pins.iter().position(|p| p.name == name);
    // `R1.1` with `R1.2`: separate ones.
    let separate: Vec<(usize, usize)> = pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, at(&format!("{}.2", p.name.strip_suffix(".1")?))?)))
        .collect();
    if !separate.is_empty() {
        return Some(separate);
    }
    let named = |start: &str| {
        pins.iter()
            .enumerate()
            .filter(|(_, p)| {
                p.name
                    .strip_prefix(start)
                    .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    let taps = named("R");
    if taps.is_empty() {
        // Unnamed pins in two rows, numbered around the chip: 1 is across from the last one.
        let plain = pins.len() % 2 == 0
            && symbol(comp).contains("Pack")
            && pins.iter().all(|p| p.name.is_empty());
        return plain.then(|| {
            (0..pins.len() / 2)
                .map(|i| (i, pins.len() - 1 - i))
                .collect()
        });
    }
    if let Some(common) = at("COMMON") {
        return Some(taps.into_iter().map(|t| (common, t)).collect());
    }
    // Dividers: each tap has a resistor to both ends.
    let ends = named("COM");
    (ends.len() == 2).then(|| {
        taps.into_iter()
            .flat_map(|t| [(ends[0], t), (t, ends[1])])
            .collect()
    })
}

/// The contacts of a switch or jumper, closed in its two positions: `(on, off)`.
///
/// `on` is what working it does. A changeover contact joins its middle pin to one side or the other.
#[allow(clippy::type_complexity)]
pub(crate) fn switch_pairs(
    comp: &SchematicComponent,
    pins: &[Pin],
) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
    let name = symbol(comp);
    let at = |n: &str| pins.iter().position(|p| p.name == n);
    let all = |n: &str| -> Vec<usize> {
        pins.iter()
            .enumerate()
            .filter(|(_, p)| p.name == n)
            .map(|(i, _)| i)
            .collect()
    };
    // Bridged as drawn, open after a cut; or open, and closed by a blob of solder.
    if library(comp) == "Jumper" || numbered(comp, "JP") || numbered(comp, "SJ") {
        if let (Some(a), Some(b), Some(c)) = (at("A"), at("B"), at("C")) {
            let first = (a, c);
            let second = (c, b);
            return if name.contains("Bridged123") {
                (vec![first, second], Vec::new())
            } else if name.contains("Bridged23") {
                (vec![first], vec![second])
            } else if name.contains("Bridged12") {
                (vec![second], vec![first])
            } else {
                (vec![first], Vec::new())
            };
        }
        let pair = vec![(0, 1)];
        return (pair, Vec::new());
    }
    // `B` is the lever and `A` and `C` are what it reaches.
    let (a, b, c) = (all("A"), all("B"), all("C"));
    if !c.is_empty() && a.len() == b.len() && b.len() == c.len() {
        let pairs = |side: &[usize]| b.iter().copied().zip(side.iter().copied()).collect();
        return (pairs(&c), pairs(&a));
    }
    if name.contains("DIP_x") && pins.len() % 2 == 0 {
        let mut order: Vec<usize> = (0..pins.len()).collect();
        order.sort_by_key(|&i| pins[i].number.parse::<usize>().unwrap_or(usize::MAX));
        let n = order.len();
        return (
            (0..n / 2).map(|i| (order[i], order[n - 1 - i])).collect(),
            Vec::new(),
        );
    }
    // Four pins of one button: 1 with 2 and 3 with 4, or two pins of each name.
    let mut pairs = match (a.len(), b.len(), at("1"), at("2"), at("3"), at("4")) {
        (2, 2, ..) => vec![(a[0], a[1]), (b[0], b[1]), (a[0], b[0])],
        (_, _, Some(one), Some(two), Some(three), Some(four)) if name.contains("Push") => {
            vec![(one, two), (three, four)]
        }
        _ => vec![(0, 1.min(pins.len().saturating_sub(1)))],
    };
    if name.starts_with("SW_DPST") && pins.len() == 4 {
        pairs = vec![(0, 1), (2, 3)];
    }
    let opens = name.contains("Push_Open") || name.contains("Opener") || name.ends_with("_NC");
    if opens {
        (Vec::new(), pairs)
    } else {
        (pairs, Vec::new())
    }
}

fn ohms_in(comp: &SchematicComponent) -> Option<f64> {
    parse_kicad_component_value(&comp.value, true)
        .ok()
        .map(|v| v.value)
        .filter(|v| (0.01..1e7).contains(v))
}

/// `12V 5W`: the resistance when it is on.
fn ohms_from_watts(text: &str) -> Option<f64> {
    let up = text.to_ascii_uppercase();
    let volts = volts_in(&up)?;
    let watts = up
        .split([' ', '/', ','])
        .find_map(|w| w.strip_suffix('W')?.parse::<f64>().ok())?;
    (watts > 0.0).then_some(volts * volts / watts)
}

pub(super) fn place(comp: &SchematicComponent, pins: &[Pin], safe_ref: &str) -> Option<Placed> {
    let mut out = Lines::new(safe_ref);
    let name = symbol(comp);
    let up = format!("{} {}", comp.value, comp.lib_id).to_ascii_uppercase();
    let class = ComponentClass::classify(comp);

    if is_net_tie(comp) {
        for pin in pins.iter().skip(1) {
            out.resistor(&pins[0].node, &pin.node, 1e-3);
        }
        return Some(out.done(None));
    }
    if is_fuse(comp) {
        let amps = probio_kicad::library::rated_amps(&comp.value);
        // At its rated current a fuse drops about a tenth of a volt.
        let ohms = amps.map_or(0.05, |a| (0.1 / a).clamp(1e-3, 5.0));
        let ammeter = out.sensed_resistor(&pins[0].node, &pins[1].node, ohms);
        return Some(Placed {
            ammeter: Some(ammeter),
            ..out.done(None)
        });
    }
    if let Some(placed) = load(comp, pins, name, &up, safe_ref) {
        return Some(placed);
    }
    let alternating = pins
        .iter()
        .filter(|p| p.name.starts_with("AC") || p.name.is_empty())
        .count();
    let four = pins.len() == 4 && alternating == 2 && node(pins, &["+"]).is_some();
    if library(comp) == "Diode_Bridge"
        || name.starts_with("D_Bridge")
        || (four && (numbered(comp, "BR") || numbered(comp, "D") || numbered(comp, "DB")))
    {
        let (plus, minus) = (node(pins, &["+"])?, node(pins, &["-"])?);
        let ac: Vec<&Pin> = pins
            .iter()
            .filter(|p| p.name != "+" && p.name != "-")
            .collect();
        if ac.len() != 2 {
            return None;
        }
        for pin in ac {
            out.diode(&pin.node, plus);
            out.diode(minus, &pin.node);
        }
        return Some(out.done(None));
    }
    if class.is_diode() && pins.len() > 2 {
        return diodes(comp, class, pins, out);
    }
    if matches!(class, ComponentClass::Bjt | ComponentClass::Mosfet) && pins.len() >= 6 {
        return transistors(comp, class, pins, out);
    }
    if up.contains("RELAY") || library(comp) == "Relay" {
        return relay(comp, pins, out);
    }
    if let Some(placed) = charger(&up, pins, safe_ref) {
        return Some(placed);
    }
    if library(comp) == "Reference_Voltage" || up.contains("LM4040") || up.contains("LM4041") {
        return reference(comp, pins, out);
    }
    let about = comp.about.to_ascii_uppercase();
    if library(comp) == "Isolator" || up.contains("OPTO") || about.contains("OPTOCOUPLER") {
        return optocoupler(comp, pins, out);
    }
    if let Some(placed) = amplifiers(comp, pins, safe_ref) {
        return Some(placed);
    }
    thermometer(&up, pins, out)
}

/// The op-amps or comparators of a chip that is drawn whole, as one box.
fn amplifiers(comp: &SchematicComponent, pins: &[Pin], safe_ref: &str) -> Option<Placed> {
    /// Out, minus and plus of each.
    const DUAL: [[&str; 3]; 2] = [["1", "2", "3"], ["7", "6", "5"]];
    const QUAD: [[&str; 3]; 4] = [
        ["1", "2", "3"],
        ["7", "6", "5"],
        ["8", "9", "10"],
        ["14", "13", "12"],
    ];
    const QUAD_COMPARATOR: [[&str; 3]; 4] = [
        ["2", "4", "5"],
        ["1", "6", "7"],
        ["14", "8", "9"],
        ["13", "10", "11"],
    ];
    let kind = probio_kicad::library::amplifier_kind(&comp.value)?;
    let mut found: Vec<[&Pin; 3]> = Vec::new();
    let (plus, minus);
    if pins.iter().all(|p| p.name.is_empty() || p.name == p.number) {
        let at = |n: &str| pins.iter().find(|p| p.number == n);
        // Every maker keeps to these.
        let (table, high, low): (&[[&str; 3]], _, _) = match (pins.len(), kind) {
            (8, _) => (&DUAL, "8", "4"),
            (14, ComponentClass::Comparator) => (&QUAD_COMPARATOR, "3", "12"),
            (14, _) => (&QUAD, "4", "11"),
            _ => return None,
        };
        for [o, n, p] in table {
            found.push([at(o)?, at(n)?, at(p)?]);
        }
        (plus, minus) = (at(high)?, at(low)?);
    } else {
        for tag in ["A", "B", "C", "D", "1", "2", "3", "4"] {
            let one = |forms: &[&str]| {
                forms
                    .iter()
                    .find_map(|f| find(pins, &[f.replace('#', tag).as_str()]))
            };
            if let (Some(o), Some(n), Some(p)) = (
                one(&["OUT#", "#OUT", "#O", "O#", "VO#", "VOUT#"]),
                one(&["#-", "#IN-", "IN#-", "IN-#", "-IN#", "-#", "INN#", "INM#"]),
                one(&["#+", "#IN+", "IN#+", "IN+#", "+IN#", "+#", "INP#"]),
            ) {
                found.push([o, n, p]);
            }
        }
        plus = find(pins, &["V+", "VCC", "VDD", "VS", "VS+", "VCC+", "+VS"])?;
        minus = find(pins, &["V-", "VEE", "VSS", "GND", "VS-", "VCC-", "-VS"])?;
    }
    if found.is_empty() || plus.net.is_none() || minus.net.is_none() {
        return None;
    }
    let (model, card, note) = match match_model(kind, &comp.value, &comp.lib_id, "", &comp.about) {
        ModelMatch::Exact(m) => (m.name.to_string(), m.spice_card.to_string(), None),
        ModelMatch::StandIn {
            name, card, reason, ..
        } => (name, card, Some(format!("simulated as a {reason}"))),
        ModelMatch::LeftOut { .. } => return None,
    };
    let mut out = Lines::new(safe_ref);
    for [o, n, p] in found {
        // One that is not used has no output to work out.
        if o.net.is_some() {
            out.add(
                'X',
                &format!(
                    "{} {} {} {} {} {model}",
                    p.node, n.node, plus.node, minus.node, o.node
                ),
            );
        }
    }
    Some(Placed {
        models: vec![card],
        ..out.done(note)
    })
}

/// An LED that opens a transistor, in the pinouts nearly all of them share.
fn optocoupler(comp: &SchematicComponent, pins: &[Pin], mut out: Lines) -> Option<Placed> {
    let about = comp.about.to_ascii_uppercase();
    if !about.contains("OPTOCOUPLER")
        || [
            "DARLINGTON",
            "TRIAC",
            "LOGIC",
            "SCHMITT",
            "HIGH SPEED",
            "AC/DC",
            "GATE",
        ]
        .iter()
        .any(|w| about.contains(w))
    {
        return None;
    }
    let mut order: Vec<&Pin> = pins.iter().collect();
    order.sort_by_key(|p| p.number.parse::<u32>().unwrap_or(u32::MAX));
    let silent = |p: &Pin| p.name.is_empty() || p.name == "NC" || p.name == p.number;
    let named = [
        &["A", "ANODE"],
        &["K", "CATHODE"],
        &["E", "EMITTER"],
        &["C", "COLLECTOR"],
    ]
    .map(|names| find(pins, names));
    // Four pins per channel: anode, cathode, emitter, collector. Six with one for the base.
    let [a, k, e, c] = match (named, &order[..]) {
        ([Some(a), Some(k), Some(e), Some(c)], _) => [a, k, e, c],
        (_, [a, k, e, c] | [a, k, _, e, c, _]) if pins.iter().all(silent) => [*a, *k, *e, *c],
        _ => return None,
    }
    .map(|p| p.node.as_str());
    // The lowest it is sold with: `CTR 50-300%`.
    let ratio = about
        .split("CTR")
        .nth(1)
        .and_then(|t| {
            t.trim_start_matches([' ', '%', '>'])
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<f64>()
                .ok()
        })
        .filter(|p| (5.0..=1000.0).contains(p))
        .map_or(1.0, |p| p / 100.0);
    let middle = out.inner("led");
    let ammeter = out.add('V', &format!("{a} {middle} dc 0"));
    let model = "D_OPTO";
    out.add('D', &format!("{middle} {k} {model}"));
    out.add(
        'B',
        &format!(
            "{c} {e} I=1e-9*v({c},{e})+max(0,i({ammeter}))*{ratio}*tanh(max(0,v({c},{e}))/0.15)"
        ),
    );
    let note = format!(
        "simulated as a generic optocoupler that passes on {:.0} % of its LED current",
        ratio * 100.0
    );
    Some(Placed {
        ammeter: Some(ammeter),
        models: vec![format!(".model {model} D(Is=1e-16 N=1.5 Rs=2 Cjo=30p)")],
        ..out.done(Some(note))
    })
}

/// Things that turn current into something else, as the resistance they show.
fn load(
    comp: &SchematicComponent,
    pins: &[Pin],
    name: &str,
    up: &str,
    safe_ref: &str,
) -> Option<Placed> {
    let mut out = Lines::new(safe_ref);
    let is = |start: &str| name.starts_with(start);
    if is("Motor_Servo") || (up.contains("SERVO") && pins.len() == 3) {
        let (plus, minus) = (node(pins, &["+", "VCC", "V+"])?, node(pins, &["-", "GND"])?);
        let signal = node(pins, &["PWM", "SIG", "S"])?;
        out.resistor(plus, minus, 500.0);
        out.resistor(signal, minus, 1e4);
        return Some(out.done(Some(
            "simulated as an idle servo that takes 10 mA at 5 V".to_string(),
        )));
    }
    if is("Stepper_Motor_bipolar") {
        for (k, pair) in pins.chunks(2).take(2).enumerate() {
            let [a, b] = pair else { return None };
            let middle = out.inner(&format!("coil{k}"));
            out.resistor(&a.node, &middle, ohms_in(comp).unwrap_or(10.0));
            out.add('L', &format!("{middle} {} 5m", b.node));
        }
        return Some(out.done(Some(
            "simulated as two coils of 10 Ω and 5 mH that don't turn".to_string(),
        )));
    }
    let [a, b] = pins else { return None };
    let numbered = |l: &str| numbered(comp, l);
    // Resistance, inductance, and what was assumed.
    let (ohms, henries, assumed) = if is("Speaker") || numbered("LS") {
        match ohms_in(comp) {
            Some(r) => (r, 0.0, None),
            None => (8.0, 0.0, Some("simulated as 8 Ω")),
        }
    } else if is("Buzzer") || numbered("BZ") {
        match ohms_in(comp) {
            Some(r) => (r, 0.0, None),
            None => (
                170.0,
                0.0,
                Some("simulated as 170 Ω, what a common 5 V buzzer takes"),
            ),
        }
    } else if is("Motor_DC") || is("Fan") || (numbered("M") && up.contains("MOTOR")) {
        match ohms_in(comp).or_else(|| ohms_from_watts(&comp.value)) {
            Some(r) => (r, 1e-3, None),
            None => (
                10.0,
                1e-3,
                Some("simulated as 10 Ω and 1 mH, a small motor that is held still"),
            ),
        }
    } else if is("Lamp") || numbered("LA") || is("Heater") {
        (
            ohms_from_watts(&comp.value).or_else(|| ohms_in(comp))?,
            0.0,
            None,
        )
    } else {
        return None;
    };
    let ammeter = if henries > 0.0 {
        let middle = out.inner("coil");
        let ammeter = out.sensed_resistor(&a.node, &middle, ohms);
        out.add('L', &format!("{middle} {} {henries:e}", b.node));
        ammeter
    } else {
        out.sensed_resistor(&a.node, &b.node, ohms)
    };
    Some(Placed {
        ammeter: Some(ammeter),
        ..out.done(assumed.map(str::to_string))
    })
}

/// Several diodes in one part, told apart by the names of the pins: `A A K`, `RK GK BK A`, `A COM K`.
fn diodes(
    comp: &SchematicComponent,
    class: ComponentClass,
    pins: &[Pin],
    mut out: Lines,
) -> Option<Placed> {
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let number = |n: &str| pins.iter().position(|p| p.number == n);
    let part = comp.value.to_ascii_uppercase();
    let common = pins
        .iter()
        .position(|p| matches!(p.name.as_str(), "COM" | "COMMON"));
    let side = |letter: char| -> Vec<usize> {
        pins.iter()
            .enumerate()
            .filter(|(_, p)| {
                let bare = p.name.trim_end_matches(|c: char| c.is_ascii_digit());
                bare.len() <= 2 && (bare.starts_with(letter) || bare.ends_with(letter))
            })
            .map(|(i, _)| i)
            .collect()
    };
    let (anodes, cathodes) = (side('A'), side('K'));
    if let (Some(one), Some(two), Some(three), 3) =
        (number("1"), number("2"), number("3"), pins.len())
    {
        // KiCad gives these no names, or ones that don't say which end is which.
        if part.starts_with("BAT54C") || part.starts_with("BAV70") {
            pairs = vec![(one, three), (two, three)];
        } else if part.starts_with("BAT54A") || part.starts_with("BAW56") {
            pairs = vec![(three, one), (three, two)];
        } else if part.starts_with("BAT54S") || part.starts_with("BAV99") {
            pairs = vec![(one, three), (three, two)];
        }
    }
    if pairs.is_empty() {
        if let (Some(middle), [a], [k]) = (common, &anodes[..], &cathodes[..]) {
            pairs = vec![(*a, middle), (middle, *k)];
        } else if anodes.len() == 1 {
            pairs = cathodes.iter().map(|&k| (anodes[0], k)).collect();
        } else if cathodes.len() == 1 {
            pairs = anodes.iter().map(|&a| (a, cathodes[0])).collect();
        } else if anodes.len() == cathodes.len() {
            // `RA` with `RK`, `A1` with `K1`.
            let key = |i: usize| pins[i].name.replace(['A', 'K'], "");
            for &a in &anodes {
                pairs.push((a, *cathodes.iter().find(|&&k| key(k) == key(a))?));
            }
        }
    }
    if pairs.is_empty() {
        return None;
    }
    let mut kinds: Vec<String> = Vec::new();
    let mut models = Vec::new();
    for (a, k) in pairs {
        // The color of one LED of several is in the name of its own pin.
        let color = [&pins[a].name, &pins[k].name].iter().find_map(|n| {
            (class == ComponentClass::Led && n.len() == 2).then(|| match n.as_bytes()[0] {
                b'R' => Some("RED"),
                b'G' => Some("GREEN"),
                b'B' => Some("BLUE"),
                b'W' => Some("WHITE"),
                _ => None,
            })?
        });
        let (model, card, kind) = match match_model(
            class,
            color.unwrap_or(&comp.value),
            &comp.lib_id,
            "",
            &comp.about,
        ) {
            ModelMatch::Exact(m) => (m.name.to_string(), m.spice_card.to_string(), None),
            ModelMatch::StandIn {
                name, card, reason, ..
            } => (name, card, Some(reason)),
            ModelMatch::LeftOut { .. } => return None,
        };
        out.add('D', &format!("{} {} {model}", pins[a].node, pins[k].node));
        models.push(card);
        if let Some(kind) = kind.filter(|k| !kinds.contains(k)) {
            kinds.push(kind);
        }
    }
    let note = (!kinds.is_empty()).then(|| format!("simulated as {}s", kinds.join("s and ")));
    Some(Placed {
        models,
        ..out.done(note)
    })
}

/// Two transistors drawn as one symbol: `D1 G1 S1 D2 G2 S2`.
fn transistors(
    comp: &SchematicComponent,
    class: ComponentClass,
    pins: &[Pin],
    mut out: Lines,
) -> Option<Placed> {
    let (letter, roles) = if class == ComponentClass::Bjt {
        ('Q', ["C", "B", "E"])
    } else {
        ('M', ["D", "G", "S"])
    };
    node(pins, &[&format!("{}2", roles[0])])?;
    let (model, card, reason) = match match_model(class, &comp.value, &comp.lib_id, "", &comp.about)
    {
        ModelMatch::Exact(m) if !m.spice_card.starts_with(".subckt") => {
            (m.name.to_string(), m.spice_card.to_string(), None)
        }
        ModelMatch::StandIn {
            name, card, reason, ..
        } if !card.starts_with(".subckt") => (name, card, Some(reason)),
        _ => return None,
    };
    for k in 1..=2 {
        let [a, b, c] = roles.map(|r| node(pins, &[&format!("{r}{k}")]));
        let (a, b, c) = (a?, b?, c?);
        let bulk = if letter == 'M' {
            format!(" {c}")
        } else {
            String::new()
        };
        out.add(letter, &format!("{a} {b} {c}{bulk} {model}"));
    }
    Some(Placed {
        models: vec![card],
        ..out.done(reason.map(|r| format!("simulated as two of a {r}")))
    })
}

/// A coil that moves contacts.
fn relay(comp: &SchematicComponent, pins: &[Pin], mut out: Lines) -> Option<Placed> {
    let at = |n: &str| pins.iter().find(|p| p.number == n).map(|p| p.node.as_str());
    // Moving contact, closed at rest, closed when it is on.
    let mut contacts: Vec<(&str, Option<&str>, Option<&str>)> = Vec::new();
    let coil = if let (Some(a), Some(b)) = (at("A1"), at("A2")) {
        // Numbered as EN 50005 says: 11 moves between 12 and 14; 13 and 14 close.
        for tens in 1..=4 {
            let pin = |unit: u8| at(&format!("{tens}{unit}"));
            if let Some(moving) = pin(1) {
                contacts.push((moving, pin(2), pin(4)));
            } else if let (Some(one), Some(other)) = (pin(3), pin(4)) {
                contacts.push((one, None, Some(other)));
            }
        }
        (a, b)
    } else {
        // Small relays numbered by their pins. Only those that all makers number alike.
        let name = format!("{} {}", comp.lib_id, comp.value).to_ascii_uppercase();
        if name.contains("G5Q") && pins.len() == 5 {
            contacts.push((at("2")?, at("4"), at("3")));
            (at("1")?, at("5")?)
        } else if (name.contains("SRD") || name.contains("G5LE")) && pins.len() <= 5 {
            contacts.push((at("1")?, at("4"), at("3")));
            (at("2")?, at("5")?)
        } else if name.contains("G5V-2") {
            contacts.push((at("4")?, at("6"), at("8")));
            contacts.push((at("13")?, at("11"), at("9")));
            (at("1")?, at("16")?)
        } else if name.contains("G6K-2") {
            contacts.push((at("3")?, at("2"), at("4")));
            contacts.push((at("6")?, at("7"), at("5")));
            (at("1")?, at("8")?)
        } else {
            return None;
        }
    };
    if contacts.is_empty() {
        return None;
    }
    let value = comp.value.to_ascii_uppercase();
    let known = coil_volts(&value).or_else(|| {
        comp.about
            .to_ascii_uppercase()
            .split(',')
            .find(|p| p.contains("COIL"))
            .and_then(volts_in)
    });
    let volts = known.unwrap_or(5.0);
    // Small relays take about 0.4 W.
    let ohms = volts * volts / 0.4;
    let middle = out.inner("coil");
    let ammeter = out.sensed_resistor(coil.0, &middle, ohms);
    out.add('L', &format!("{middle} {} {:e}", coil.1, ohms * 2e-3));
    // It closes at 70 % of its voltage, opens at 20 %, and its contacts take a moment to move.
    let (target, moved) = (out.inner("pull"), out.inner("moved"));
    let pulled = format!("abs(v({},{}))/{volts}", coil.0, coil.1);
    let on = above(&pulled, &format!("0.7-0.5*v({moved})"), 40.0);
    out.add('B', &format!("{target} 0 V={on}"));
    out.resistor(&target, &moved, 1e3);
    out.add('C', &format!("{moved} 0 2u"));
    for (moving, rest, on) in contacts {
        for (other, closed) in [
            (
                rest,
                format!("(1-{})", above(&format!("v({moved})"), "0.2", 40.0)),
            ),
            (on, above(&format!("v({moved})"), "0.8", 40.0)),
        ] {
            if let Some(other) = other {
                out.add(
                    'B',
                    &format!("{moving} {other} I=v({moving},{other})*(1e-9+20*{closed})"),
                );
            }
        }
    }
    let note = known
        .is_none()
        .then(|| "its coil voltage isn't in its value; taken to be 5 V".to_string());
    Some(Placed {
        ammeter: Some(ammeter),
        ..out.done(note)
    })
}

/// `SRD-05VDC-SL-C`, `G5LE-1-DC12`, `12V`.
fn coil_volts(value: &str) -> Option<f64> {
    volts_in(&value.replace("VDC", "V "))
        .or_else(|| {
            value
                .split(['-', ' ', '_'])
                .find_map(|w| w.strip_prefix("DC")?.parse().ok())
        })
        .filter(|v| (1.0..=240.0).contains(v))
}

/// A voltage reference: a shunt from cathode to anode, or one with an output.
fn reference(comp: &SchematicComponent, pins: &[Pin], mut out: Lines) -> Option<Placed> {
    if probio_kicad::find_curated_model(&comp.value).is_some() {
        return None;
    }
    let volts = described_output_volts(&comp.about)
        .or_else(|| volts_in(&comp.about.to_ascii_uppercase()))
        .or_else(|| {
            comp.value
                .split(['-', '_', ' '])
                .find_map(|t| t.contains('.').then(|| t.parse().ok())?)
        })
        .filter(|v| (0.5..=20.0).contains(v))?;
    if let (Some(k), Some(a)) = (node(pins, &["K", "CATHODE"]), node(pins, &["A", "ANODE"])) {
        // It takes 60 µA to work, and then holds its voltage within a few millivolts.
        out.add(
            'B',
            &format!("{k} {a} I=60u*tanh(v({k},{a})*2)+max(0,(v({k},{a})-{volts})*2)"),
        );
        out.diode(a, k);
        return Some(out.done(Some(format!(
            "simulated as a generic {volts} V shunt reference"
        ))));
    }
    let input = node(pins, &["IN", "VIN", "V+", "VDD", "VCC"])?;
    let output = node(pins, &["OUT", "VOUT", "VREF"])?;
    let ground = node(pins, &["GND", "VSS", "V-"])?;
    let made = out.inner("ref");
    let supply = format!("v({input},{ground})");
    out.add(
        'B',
        &format!("{made} {ground} V=min({volts},max(0,{supply}-0.2))"),
    );
    let sense = out.inner("sense");
    out.resistor(&made, &sense, 0.5);
    let ammeter = out.add('V', &format!("{sense} {output} dc 0"));
    out.add(
        'B',
        &format!("{input} {ground} I=100u*tanh({supply})+max(0,i({ammeter}))"),
    );
    Some(Placed {
        ammeter: Some(ammeter),
        ..out.done(Some(format!("simulated as a generic {volts} V reference")))
    })
}

/// Chargers for one lithium cell: a constant current that a resistor sets, then a constant voltage.
fn charger(up: &str, pins: &[Pin], safe_ref: &str) -> Option<Placed> {
    // Name, how much more flows into the cell than out of PROG, and the volts below which a flat
    // cell gets a tenth.
    const CHARGERS: &[(&str, f64, f64)] = &[
        ("TP4056", 1200.0, 2.9),
        ("TP4054", 1000.0, 2.9),
        ("TP4057", 1000.0, 2.9),
        ("LTC4054", 1000.0, 2.9),
        ("MCP73831", 1000.0, 2.8),
        ("MCP73832", 1000.0, 2.8),
    ];
    let (name, ratio, flat) = CHARGERS.iter().find(|(n, ..)| up.contains(n))?;
    let volts = match up.split_once(name)?.1.as_bytes() {
        [b'T', b'-', kind, ..] | [b'-', kind, ..] if name.starts_with("MCP") => match kind {
            b'3' => 4.35,
            b'4' => 4.4,
            b'5' => 4.5,
            _ => 4.2,
        },
        _ => 4.2,
    };
    let supply = node(pins, &["VCC", "VDD"])?;
    let cell = node(pins, &["BAT", "VBAT"])?;
    let ground = node(pins, &["GND", "VSS"])?;
    let prog = node(pins, &["PROG"])?;
    let mut out = Lines::new(safe_ref);
    let (vcc, vbat) = (
        format!("v({supply},{ground})"),
        format!("v({cell},{ground})"),
    );

    let mut allowed = above(&vcc, "3.8", 20.0);
    if let Some(enable) = node(pins, &["CE"]) {
        out.resistor(enable, ground, 1e8);
        let on = above(&format!("v({enable},{ground})"), "0.9", 20.0);
        allowed = format!("{allowed}*{on}");
    }
    if let Some(sensor) = node(pins, &["TEMP"]) {
        // Too hot below 45 % of the supply and too cold above 80 %. At ground it is not used.
        out.resistor(sensor, ground, 1e8);
        let at = format!("v({sensor},{ground})");
        let cold = above(&at, &format!("0.8*{vcc}"), 50.0);
        let used = above(&at, "0.2", 50.0);
        let hot = format!("(1-{})", above(&at, &format!("0.45*{vcc}"), 50.0));
        allowed = format!("{allowed}*(1-{cold})*(1-{used}*{hot})");
    }
    // PROG is held at 1 V, less as the cell gets full or the supply too low for it.
    let share = out.inner("share");
    let filling = format!("min(1,max(0,min(({volts}-{vbat})*40,({vcc}-{vbat}-0.05)*5)))");
    let gentle = format!("(0.1+0.9*{})", above(&vbat, &flat.to_string(), 40.0));
    out.add(
        'B',
        &format!("{share} {ground} V={allowed}*min({filling},{gentle})"),
    );
    let sense = out.inner("prog");
    let set = out.add('V', &format!("{share} {sense} dc 0"));
    out.resistor(&sense, prog, 1.0);
    out.resistor(prog, ground, 1e8);
    let middle = out.inner("out");
    out.add('B', &format!("{supply} {middle} I={ratio}*max(0,i({set}))"));
    let ammeter = out.add('V', &format!("{middle} {cell} dc 0"));
    out.add('B', &format!("{supply} {ground} I=150u*tanh({vcc})"));

    // Below a tenth of the current that was set, the cell is full.
    let level = format!("v({share},{ground})");
    let busy = format!("{allowed}*{}", above(&level, "0.095", 200.0));
    let full = format!("{allowed}*(1-{})", above(&level, "0.095", 200.0));
    if let Some(pin) = node(pins, &["CHRG", "STAT"]) {
        out.add(
            'B',
            &format!("{pin} {ground} I={busy}*v({pin},{ground})/30"),
        );
        if *name == "MCP73831" {
            out.add(
                'B',
                &format!("{supply} {pin} I={full}*v({supply},{pin})/100"),
            );
        }
        out.resistor(pin, ground, 1e8);
    }
    if let Some(pin) = node(pins, &["STDBY"]) {
        out.add(
            'B',
            &format!("{pin} {ground} I={full}*v({pin},{ground})/30"),
        );
        out.resistor(pin, ground, 1e8);
    }
    Some(Placed {
        ammeter: Some(ammeter),
        ..out.done(Some(format!(
            "simulated as a charger for one cell up to {volts} V, without the timer and without \
             charging less when it gets hot"
        )))
    })
}

/// Sensors whose output is a voltage that follows the temperature.
fn thermometer(up: &str, pins: &[Pin], mut out: Lines) -> Option<Placed> {
    // Volts at 0 °C, volts per degree.
    const SENSORS: &[(&str, f64, f64)] = &[
        ("LM35", 0.0, 0.01),
        ("LM34", 0.32, 0.018),
        ("TMP35", 0.0, 0.01),
        ("TMP36", 0.5, 0.01),
        ("TMP37", 0.0, 0.02),
        ("MCP9700", 0.5, 0.01),
        ("MCP9701", 0.4, 0.0195),
    ];
    let (_, zero, slope) = SENSORS.iter().find(|(p, ..)| up.starts_with(p))?;
    let supply = node(pins, &["+VS", "VS", "VDD", "VCC", "V+"])?;
    let output = node(pins, &["VOUT", "OUT"])?;
    let ground = node(pins, &["GND"])?;
    let made = out.inner("temp");
    out.add(
        'B',
        &format!(
            "{made} {ground} V=min(max(0,v({supply},{ground})-0.5),max(0,{zero}+{slope}*temper))"
        ),
    );
    out.resistor(&made, output, 100.0);
    out.add(
        'B',
        &format!("{supply} {ground} I=60u*tanh(v({supply},{ground}))"),
    );
    Some(
        out.done(Some(
            "measures the temperature the circuit is simulated at, 27 °C unless you change it"
                .to_string(),
        )),
    )
}
