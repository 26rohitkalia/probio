//! The board of the open project as a drawing, what the last run sends through it, and trying
//! other track widths before they go to KiCad.

use std::collections::{BTreeMap, HashMap};

use probio_kicad::layout::{
    distance, read_layout, set_track_widths as widths_in, BoardLayout, Point,
};
use probio_kicad::{compute_contextual_diff, content_hash_fnv64, SchematicDocument};
use probio_sim::copper::heat::{Warmth, AIR_C};
use probio_sim::copper::room::{room_for, stretch, width_for};
use probio_sim::copper::view::point_size;
use probio_sim::copper::wiring::WiringReport;
use probio_sim::BoardCopper;
use serde::Serialize;
use tauri::ipc::Response;
use tauri::State;

use super::kicad::FileDiff;
use crate::state::{
    board_facts, AppRuntimeState, BoardFile, BoardRun, DesktopRuntime, TriedWidths,
};

/// Tracks may get this much warmer than the air. What KiCad's own calculator starts with.
const COMFORTABLE_C: f64 = 10.0;

#[derive(Debug, Serialize)]
pub struct DrawnTrack {
    net: usize,
    layer: usize,
    from: Point,
    to: Point,
    width: f64,
    /// Pieces of one arc have the same.
    source: usize,
}

#[derive(Debug, Serialize)]
pub struct DrawnPad {
    reference: String,
    number: String,
    net: Option<usize>,
    layers: Vec<usize>,
    at: Point,
    hole: f64,
    shapes: Vec<Vec<Point>>,
}

#[derive(Debug, Serialize)]
pub struct DrawnVia {
    net: usize,
    at: Point,
    size: f64,
    drill: f64,
}

#[derive(Debug, Serialize)]
pub struct DrawnFill {
    net: usize,
    layer: usize,
    outline: Vec<Point>,
}

#[derive(Debug, Serialize)]
pub struct DrawnPart {
    reference: String,
    back: bool,
    corners: [Point; 4],
}

/// A copper layer and what is between it and the next one.
#[derive(Debug, Serialize)]
pub struct StackedLayer {
    name: String,
    thickness_mm: f64,
    /// Down to the copper of the next layer. None for the last.
    gap_mm: Option<f64>,
    permittivity: Option<f64>,
    loss_tangent: Option<f64>,
}

/// Everything on the board that never changes with a run.
#[derive(Debug, Serialize)]
pub struct BoardDrawing {
    file: String,
    /// Tells versions of the file apart. Text, as a number would lose digits on the way.
    hash: String,
    layers: Vec<String>,
    stackup: Vec<StackedLayer>,
    /// The file says what the board is made of.
    has_stackup: bool,
    nets: Vec<String>,
    /// The name of each of these nets on the schematic, if it is there.
    schematic_nets: Vec<Option<String>>,
    edges: Vec<Vec<Point>>,
    tracks: Vec<DrawnTrack>,
    pads: Vec<DrawnPad>,
    vias: Vec<DrawnVia>,
    fills: Vec<DrawnFill>,
    parts: Vec<DrawnPart>,
}

/// To the micrometre, which keeps the message short.
fn short(p: Point) -> Point {
    p.map(|v| (v * 1000.0).round() / 1000.0)
}

fn short_all(points: &[Point]) -> Vec<Point> {
    points.iter().copied().map(short).collect()
}

/// A board and a schematic name the same net differently, so go by the pins on it.
pub fn names_on_schematic(doc: &SchematicDocument, board: &BoardLayout) -> Vec<Option<String>> {
    let mut net_of: HashMap<(&str, &str), &str> = HashMap::new();
    for pin in &doc.pins {
        let part = doc.components.get(pin.component.0 as usize);
        let net = pin.net.and_then(|n| doc.nets.get(n.0 as usize));
        if let (Some(part), Some(net)) = (part, net) {
            net_of.insert((&part.part, &pin.number), &net.name);
        }
    }
    let mut votes: Vec<BTreeMap<&str, usize>> = vec![BTreeMap::new(); board.nets.len()];
    for pad in &board.pads {
        let name = net_of.get(&(pad.reference.as_str(), pad.number.as_str()));
        if let (Some(net), Some(name)) = (pad.net, name) {
            *votes[net].entry(name).or_default() += 1;
        }
    }
    votes
        .into_iter()
        .map(|v| Some(v.into_iter().max_by_key(|(_, n)| *n)?.0.to_string()))
        .collect()
}

/// None if the project has no board, or one that can't be read.
#[tauri::command(async)]
pub fn get_board(state: State<'_, AppRuntimeState>) -> Result<Option<BoardDrawing>, String> {
    let _ = board_facts(&state.rt); // reads it if that was not done yet
    let (copper, schematic_nets) = {
        let rt = lock(&state)?;
        let Some(copper) = rt.board_file.as_ref().and_then(BoardFile::as_saved) else {
            return Ok(None);
        };
        let names = rt
            .doc
            .as_ref()
            .map_or_else(Vec::new, |doc| names_on_schematic(doc, &copper.layout));
        (copper, names)
    };
    Ok(Some(drawing(&copper, schematic_nets)))
}

fn stacked(board: &BoardLayout) -> Vec<StackedLayer> {
    let layers = &board.layers;
    layers
        .iter()
        .enumerate()
        .map(|(i, l)| StackedLayer {
            name: l.name.clone(),
            thickness_mm: l.thickness_mm,
            gap_mm: layers.get(i + 1).map(|n| {
                (n.depth_mm - l.depth_mm - (l.thickness_mm + n.thickness_mm) / 2.0).max(0.0)
            }),
            permittivity: l.below.map(|d| d.permittivity),
            loss_tangent: l.below.map(|d| d.loss_tangent),
        })
        .collect()
}

fn drawing(copper: &BoardCopper, schematic_nets: Vec<Option<String>>) -> BoardDrawing {
    let (path, hash) = copper.file.clone().unwrap_or_default();
    let board = &copper.layout;
    BoardDrawing {
        file: path.display().to_string(),
        hash: hash.to_string(),
        layers: board.layers.iter().map(|l| l.name.clone()).collect(),
        stackup: stacked(board),
        has_stackup: board.has_stackup,
        nets: board.nets.clone(),
        schematic_nets,
        edges: board.edges.iter().map(|e| short_all(e)).collect(),
        tracks: board
            .tracks
            .iter()
            .map(|t| DrawnTrack {
                net: t.net,
                layer: t.layer,
                from: short(t.from),
                to: short(t.to),
                width: t.width,
                source: t.source,
            })
            .collect(),
        pads: board
            .pads
            .iter()
            .map(|p| DrawnPad {
                reference: p.reference.clone(),
                number: p.number.clone(),
                net: p.net,
                layers: p.layers.clone(),
                at: short(p.at),
                hole: p.hole,
                shapes: p.shape().iter().map(|s| short_all(s)).collect(),
            })
            .collect(),
        vias: board
            .vias
            .iter()
            .map(|v| DrawnVia {
                net: v.net,
                at: short(v.at),
                size: v.size,
                drill: v.drill,
            })
            .collect(),
        fills: board
            .fills
            .iter()
            .map(|f| DrawnFill {
                net: f.net,
                layer: f.layer,
                outline: short_all(&f.outline),
            })
            .collect(),
        parts: board
            .footprints
            .iter()
            .map(|f| DrawnPart {
                reference: f.reference.clone(),
                back: f.back,
                corners: f.corners.map(short),
            })
            .collect(),
    }
}

fn lock<'a>(
    state: &'a State<'_, AppRuntimeState>,
) -> Result<std::sync::MutexGuard<'a, DesktopRuntime>, String> {
    state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())
}

/// A picture made of square points, with its values in the numbers after the header.
#[derive(Debug, Serialize)]
struct Raster {
    origin: Point,
    pitch: f64,
    columns: usize,
    rows: usize,
}

#[derive(Debug, Serialize)]
struct ZoneHeader {
    layer: usize,
    #[serde(flatten)]
    raster: Raster,
    volts_at: usize,
    density_at: usize,
}

#[derive(Debug, Serialize)]
struct NetHeader {
    net: usize,
    source: String,
    /// Five numbers for each track: its index, the voltage at both ends, RMS current and warming.
    tracks_at: usize,
    tracks: usize,
    zones: Vec<ZoneHeader>,
}

#[derive(Debug, Serialize)]
struct HeatHeader {
    #[serde(flatten)]
    raster: Raster,
    at: usize,
    /// Watts and warming of the board under it, for each part that gives off heat.
    parts: Vec<(String, f64, Option<f64>)>,
}

#[derive(Debug, Serialize)]
struct FlowHeader {
    hash: String,
    nets: Vec<NetHeader>,
    heat: Option<HeatHeader>,
}

/// What the last run sends through the board. `PRBF`, the length of a JSON header, the header, and
/// from the next multiple of 8 on, `f32` numbers that the header points into.
#[tauri::command(async)]
pub fn get_board_flow(state: State<'_, AppRuntimeState>) -> Result<Response, String> {
    let run = lock(&state)?.last_flows.clone();
    flow_message(run.as_ref()).map(Response::new)
}

fn flow_message(run: Option<&BoardRun>) -> Result<Vec<u8>, String> {
    let mut numbers: Vec<f64> = Vec::new();
    let mut header = FlowHeader {
        hash: String::new(),
        nets: Vec::new(),
        heat: None,
    };
    if let Some(run) = run {
        let board = &run.copper.layout;
        header.hash = run
            .copper
            .file
            .as_ref()
            .map_or_else(String::new, |f| f.1.to_string());
        let finest = point_size(board);
        let warmth = run.flows.warmth(&run.copper, AIR_C);
        let warm: HashMap<usize, f64> = warmth.iter().flat_map(|w| w.tracks.clone()).collect();
        for flow in &run.flows.nets {
            let copper = run.copper.net(flow.net);
            let Some(copper) = copper.as_ref() else {
                continue;
            };
            let view = copper.view(&flow.drop, finest);
            let tracks_at = numbers.len();
            for t in &view.tracks {
                #[allow(clippy::cast_precision_loss)]
                let index = t.index as f64;
                let warming = warm.get(&t.index).copied().unwrap_or(0.0);
                numbers.extend([index, t.volts[0], t.volts[1], t.rms, warming]);
            }
            let zones = view
                .zones
                .into_iter()
                .map(|z| {
                    let volts_at = numbers.len();
                    numbers.extend(z.volts);
                    let density_at = numbers.len();
                    numbers.extend(z.density);
                    ZoneHeader {
                        layer: z.layer,
                        raster: Raster {
                            origin: z.origin,
                            pitch: z.pitch,
                            columns: z.columns,
                            rows: z.rows,
                        },
                        volts_at,
                        density_at,
                    }
                })
                .collect();
            header.nets.push(NetHeader {
                net: flow.net,
                source: flow.source.clone(),
                tracks_at,
                tracks: view.tracks.len(),
                zones,
            });
        }
        header.heat = warmth.map(|Warmth { map, .. }| {
            let at = numbers.len();
            let parts = run.flows.heat.iter().map(|h| {
                let place = board.footprints.iter().find(|f| f.reference == h.part);
                let warming = place.and_then(|f| map.near(&f.corners));
                (h.part.clone(), h.watts, warming)
            });
            let parts = parts.collect();
            numbers.extend(&map.warming_c);
            HeatHeader {
                raster: Raster {
                    origin: map.origin,
                    pitch: map.pitch,
                    columns: map.columns,
                    rows: map.rows,
                },
                at,
                parts,
            }
        });
    }
    frame(&header, &numbers)
}

fn frame(header: &FlowHeader, numbers: &[f64]) -> Result<Vec<u8>, String> {
    let text = serde_json::to_vec(header).map_err(|e| e.to_string())?;
    let length = u32::try_from(text.len()).map_err(|_| "header too large".to_string())?;
    let start = (8 + text.len() + 7) & !7;
    let mut out = Vec::with_capacity(start + numbers.len() * 4);
    out.extend_from_slice(b"PRBF");
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&text);
    out.resize(start, 0);
    for v in numbers {
        // Only ever drawn, so half the size is worth more than the digits.
        #[allow(clippy::cast_possible_truncation)]
        out.extend_from_slice(&(*v as f32).to_le_bytes());
    }
    Ok(out)
}

/// A track with those that continue it, and how wide they can and should be.
#[derive(Debug, Serialize)]
pub struct TrackAdvice {
    /// Tracks, and what they are in the file, for changing them.
    tracks: Vec<usize>,
    sources: Vec<usize>,
    length_mm: f64,
    /// The narrowest width that stays within `comfortable_c` at the current of the last run.
    enough_mm: Option<f64>,
    comfortable_c: f64,
    /// The widest that keeps its distance, and what it would come too close to.
    room_mm: Option<f64>,
    beside: Option<String>,
    clearance_mm: f64,
}

#[tauri::command(async)]
pub fn get_track_advice(
    track: usize,
    amps: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<TrackAdvice, String> {
    let copper = board_facts(&state.rt).copper.ok_or("no board")?;
    let board = &copper.layout;
    let first = board.tracks.get(track).ok_or("no such track")?;
    let tracks = stretch(board, track);
    let mut sources: Vec<usize> = tracks.iter().map(|&t| board.tracks[t].source).collect();
    sources.dedup();
    let thickness = board.layers[first.layer].thickness_mm;
    let room = room_for(board, &tracks, copper.clearance_mm);
    Ok(TrackAdvice {
        length_mm: tracks
            .iter()
            .map(|&t| distance(board.tracks[t].from, board.tracks[t].to))
            .sum(),
        enough_mm: amps
            .filter(|a| *a > 0.0)
            .map(|a| width_for(a, COMFORTABLE_C, thickness)),
        comfortable_c: COMFORTABLE_C,
        room_mm: room.as_ref().map(|r| r.width),
        beside: room.map(|r| r.beside),
        clearance_mm: copper.clearance_mm,
        tracks,
        sources,
    })
}

/// Simulate the board, with its copper between the parts, or the schematic with ideal wires. The
/// copper is worked out by the next run.
#[tauri::command]
pub fn set_board_wires(on: bool, state: State<'_, AppRuntimeState>) -> Result<(), String> {
    lock(&state)?.wires.on = on;
    Ok(())
}

/// What the copper between the parts was worth in the last run with it.
#[tauri::command(async)]
pub fn get_wiring(state: State<'_, AppRuntimeState>) -> Result<Option<WiringReport>, String> {
    Ok(lock(&state)?.wires.report())
}

/// Give tracks other widths in every run from now on, by what they are in the file. Replaces the
/// widths set before. `hash` says which version of the board they were chosen on.
#[tauri::command(async)]
pub fn set_track_widths(
    hash: String,
    widths: BTreeMap<usize, f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<(), String> {
    if let Some(bad) = widths.values().find(|w| !(0.05..=50.0).contains(*w)) {
        return Err(format!("A track can't be {bad} mm wide"));
    }
    let _ = board_facts(&state.rt); // reads the board again if it was saved
    let mut rt = lock(&state)?;
    let board = rt.board_file.as_mut().ok_or("no board")?;
    if !board.try_widths(&hash, widths) {
        return Err("The board has changed since".to_string());
    }
    Ok(())
}

/// A board with other widths, ready to be written.
pub struct BoardChange {
    pub to: TriedWidths,
    pub diff: FileDiff,
    /// What KiCad knows each of the tracks by, and their widths.
    pub by_id: Vec<(String, f64)>,
}

/// None if no widths were tried. Fails if the board has been changed since. `live` is the board as
/// KiCad has it open.
pub fn planned_change(
    rt: &DesktopRuntime,
    live: Option<&str>,
) -> Result<Option<BoardChange>, String> {
    let Some(to) = rt.board_file.as_ref().and_then(BoardFile::tried) else {
        return Ok(None);
    };
    let copper = rt.board_file.as_ref().and_then(BoardFile::as_saved);
    let ids = copper.as_ref().map(|c| c.layout.track_ids.as_slice());
    let by_id: Vec<(String, f64)> = to
        .widths
        .iter()
        .filter_map(|&(i, w)| Some((ids?.get(i).filter(|id| !id.is_empty())?.clone(), w)))
        .collect();
    let (old, widths) = if let Some(text) = live {
        // KiCad writes its tracks in an order of its own.
        let now = read_layout(text).map_err(|e| e.to_string())?;
        let place = |id: &String| now.track_ids.iter().position(|other| other == id);
        let widths = by_id
            .iter()
            .map(|(id, w)| Some((place(id)?, *w)))
            .collect::<Option<Vec<_>>>()
            .filter(|w| w.len() == to.widths.len())
            .ok_or("Some of these tracks are no longer on the board in KiCad")?;
        (text.to_string(), widths)
    } else {
        let old = std::fs::read_to_string(&to.path).map_err(|e| e.to_string())?;
        if content_hash_fnv64(old.as_bytes()) != to.hash {
            return Err("The board was changed in KiCad since. Set the widths again".to_string());
        }
        (old, to.widths.clone())
    };
    let new = widths_in(&old, &widths).map_err(|e| e.to_string())?;
    let diff = FileDiff {
        target_file: to.path.display().to_string(),
        diff: compute_contextual_diff(&old, &new, 1),
    };
    Ok(Some(BoardChange { to, diff, by_id }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use probio_kicad::parse_kicad_sch_str;
    use std::fmt::Write;
    use std::path::Path;

    #[test]
    fn nets_are_matched_by_their_pins() {
        let doc = parse_kicad_sch_str(
            crate::demos::demo_schematic_source("rc-mosfet").unwrap(),
            Path::new("t.kicad_sch"),
        )
        .unwrap();
        let part = doc.components.iter().find(|c| c.reference == "R1").unwrap();
        let mut pads = String::new();
        for pin in doc.pins.iter().filter(|p| p.component == part.id) {
            let n = &pin.number;
            let _ = write!(pads, "(pad \"{n}\" smd rect (at {n} 0) (size 1 1) (layers \"F.Cu\") (net \"other-{n}\"))");
        }
        let board = read_layout(&format!(
            "(kicad_pcb (general (thickness 1.6)) (layers (0 \"F.Cu\" signal)) (footprint \"R\" (layer \"F.Cu\") (at 0 0) (property \"Reference\" \"R1\") {pads}))"
        ))
        .unwrap();
        let names = names_on_schematic(&doc, &board);
        for pin in doc.pins.iter().filter(|p| p.component == part.id) {
            let other = format!("other-{}", pin.number);
            let i = board.nets.iter().position(|n| *n == other).unwrap();
            let net = &doc.nets[pin.net.unwrap().0 as usize].name;
            assert_eq!(names[i].as_ref(), Some(net));
        }
    }

    #[test]
    fn numbers_start_at_a_multiple_of_eight() {
        let message = flow_message(None).unwrap();
        assert_eq!(&message[..4], b"PRBF");
        let length = u32::from_le_bytes(message[4..8].try_into().unwrap()) as usize;
        let header: serde_json::Value = serde_json::from_slice(&message[8..8 + length]).unwrap();
        assert_eq!(header["nets"].as_array().map(Vec::len), Some(0));
        assert_eq!(message.len() % 8, 0);
    }
}
