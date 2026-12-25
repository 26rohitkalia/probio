//! Chips that switch current for logic: Darlington arrays, motor bridges, load switches.

use probio_kicad::SchematicComponent;

use super::{above, find, node, Lines, Pin, Placed};

/// A logic input read by a chip with TTL levels.
fn logic(pin: &str, ground: &str) -> String {
    above(&format!("v({pin},{ground})"), "1.5", 6.0)
}

pub(super) fn place(comp: &SchematicComponent, pins: &[Pin], safe_ref: &str) -> Option<Placed> {
    let part = comp.value.to_ascii_uppercase();
    let is = |starts: &[&str]| starts.iter().any(|s| part.starts_with(s));
    let out = Lines::new(safe_ref);
    if is(&[
        "ULN20", "ULN28", "ULQ20", "MC1413", "NCV1413", "SN7546", "TPL7407",
    ]) {
        return sinks(pins, out, if is(&["TPL7407"]) { 0.05 } else { 0.8 });
    }
    if is(&[
        "DRV8833", "TB6612", "L298", "L293", "SN754410", "DRV8871", "DRV8870",
    ]) {
        return bridge(&part, pins, out);
    }
    if comp.about.to_ascii_uppercase().contains("LOAD SWITCH")
        || is(&["TPS229", "TPS228", "AP2161", "AP2171", "AP2280"])
    {
        return load_switch(pins, out);
    }
    None
}

/// Each output pulls to ground while its input is high.
fn sinks(pins: &[Pin], mut out: Lines, drop: f64) -> Option<Placed> {
    let ground = node(pins, &["GND"])?;
    let common = node(pins, &["COM"]);
    let mut channels = 0;
    for k in 1..=8 {
        let of = |names: [&str; 2]| {
            pins.iter()
                .find(|p| names.iter().any(|n| p.name == format!("{n}{k}")))
        };
        let (Some(input), Some(output)) = (of(["I", "IN"]), of(["O", "OUT"])) else {
            continue;
        };
        channels += 1;
        let (i, o) = (&input.node, &output.node);
        // The input is 2.7 kΩ and two junctions.
        out.add(
            'B',
            &format!("{i} {ground} I=max(0,v({i},{ground})-1.2)/2.7k"),
        );
        out.resistor(i, ground, 1e5);
        let on = above(&format!("v({i},{ground})"), "2", 5.0);
        out.add(
            'B',
            &format!("{o} {ground} I=1e-9*v({o},{ground})+{on}*max(0,v({o},{ground})-{drop})/0.8"),
        );
        if let Some(common) = common {
            out.diode(o, common);
        }
        out.diode(ground, o);
    }
    (channels > 0).then(|| out.done(None))
}

/// One output that `drives` (0 to 1) to the motor supply when `high` is 1 and to ground when it is 0.
fn half_bridge(
    out: &mut Lines,
    [supply, ground, output]: [&str; 3],
    drives: &str,
    high: &str,
    ohms: f64,
) {
    let (d, h) = (
        out.inner(&format!("d{output}")),
        out.inner(&format!("h{output}")),
    );
    out.add('B', &format!("{d} 0 V={drives}"));
    out.add('B', &format!("{h} 0 V={high}"));
    // The transistor to the supply, and the one to ground.
    out.add(
        'B',
        &format!("{supply} {output} I=v({supply},{output})*(1e-8+v({d})*v({h})/{ohms})"),
    );
    out.add(
        'B',
        &format!("{output} {ground} I=v({output},{ground})*(1e-8+v({d})*(1-v({h}))/{ohms})"),
    );
    out.diode(output, supply);
    out.diode(ground, output);
}

fn bridge(part: &str, pins: &[Pin], mut out: Lines) -> Option<Placed> {
    let at = |names: &[&str]| node(pins, names);
    let ground = at(&["GND", "PGND1", "GND1"])?;
    let high = |pin: &str| logic(pin, ground);
    let mut placed = 0;
    let note =
        if part.starts_with("L298") || part.starts_with("L293") || part.starts_with("SN754410") {
            // Four halves, enabled in pairs.
            let supply = at(&["VS", "VCC2"])?;
            for (k, enable) in [
                (1, ["ENA", "EN1,2", "1,2EN"]),
                (2, ["ENA", "EN1,2", "1,2EN"]),
                (3, ["ENB", "EN3,4", "3,4EN"]),
                (4, ["ENB", "EN3,4", "3,4EN"]),
            ] {
                let input = at(&[&format!("IN{k}"), &format!("{k}A")])?;
                let output = at(&[&format!("OUT{k}"), &format!("{k}Y")])?;
                let on = at(&enable).map_or("1".to_string(), high);
                // The L298 leads the current of each pair out through a pin of its own.
                let low = at(&[if k < 3 { "SENSEA" } else { "SENSEB" }]).unwrap_or(ground);
                out.resistor(input, ground, 1e5);
                half_bridge(&mut out, [supply, low, output], &on, &high(input), 1.2);
                placed += 1;
            }
            "simulated as switches of 1.2 Ω; at high currents it drops more"
        } else {
            let sleep = at(&["SLEEP", "STBY", "NSLEEP"]).map_or("1".to_string(), high);
            for side in ["A", "B", ""] {
                let pin = |name: &str| at(&[&format!("{side}{name}")]);
                let (Some(one), Some(two)) = (pin("IN1"), pin("IN2")) else {
                    continue;
                };
                let supply = at(&["VM", "VM1"])?;
                let low = pin("ISEN").or(pin("ISENSE")).unwrap_or(ground);
                let outputs = [
                    pin("OUT1").or_else(|| pin("O1"))?,
                    pin("OUT2").or_else(|| pin("O2"))?,
                ];
                let (i1, i2) = (high(one), high(two));
                for (k, output) in outputs.into_iter().enumerate() {
                    let (mine, other) = if k == 0 { (&i1, &i2) } else { (&i2, &i1) };
                    let any = format!("(1-(1-{i1})*(1-{i2}))");
                    // Both inputs high, or no PWM, brakes: both outputs low.
                    let up = format!("{mine}*(1-{other})");
                    let up = match at(&[&format!("PWM{side}")]) {
                        Some(pwm) => format!("{up}*{}", high(pwm)),
                        None => up,
                    };
                    half_bridge(
                        &mut out,
                        [supply, low, output],
                        &format!("{sleep}*{any}"),
                        &up,
                        0.4,
                    );
                    placed += 1;
                }
                out.resistor(one, ground, 1e5);
                out.resistor(two, ground, 1e5);
            }
            "simulated as switches of 0.4 Ω. Its current limit is not"
        };
    (placed > 0).then(|| out.done(Some(note.to_string())))
}

/// A transistor between a supply and a load, with an input that closes it.
fn load_switch(pins: &[Pin], mut out: Lines) -> Option<Placed> {
    let input = node(pins, &["VIN", "IN"])?;
    let output = node(pins, &["VOUT", "OUT"])?;
    let ground = node(pins, &["GND"])?;
    let enable = find(pins, &["ON", "EN"])?;
    let on = logic(&enable.node, ground);
    let on = if enable.low { format!("(1-{on})") } else { on };
    let middle = out.inner("sense");
    let ammeter = out.add('V', &format!("{input} {middle} dc 0"));
    out.add(
        'B',
        &format!("{middle} {output} I=v({middle},{output})*(1e-9+{on}/0.05)"),
    );
    Some(Placed {
        ammeter: Some(ammeter),
        ..out.done(Some(
            "simulated as a switch of 50 mΩ. Its current limit is not".to_string(),
        ))
    })
}
