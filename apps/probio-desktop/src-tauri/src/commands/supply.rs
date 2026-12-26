//! What a chip of the open board sees when it looks into its supply, and which capacitors it lacks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use probio_kicad::SchematicDocument;
use probio_sim::copper::supply::{loads, Load, Need, SupplyCopper, SupplyFix};
use probio_sim::BoardCopper;
use tauri::{AppHandle, Emitter, State};

use crate::state::{board_facts, emit_progress, AppRuntimeState, STOPPED};

const JOB: &str = "Supply Impedance";

/// The copper solved last. Another target or frequency needs no new solution.
static LAST: Mutex<Option<Solved>> = Mutex::new(None);

struct Solved {
    doc: SchematicDocument,
    copper: Option<Arc<BoardCopper>>,
    load: Load,
    volts: f64,
    supply: Arc<SupplyCopper>,
}

/// Every chip on a named supply of the open schematic.
#[tauri::command]
pub fn supply_loads(state: State<'_, AppRuntimeState>) -> Result<Vec<Load>, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    Ok(loads(rt.doc.as_ref().ok_or("no schematic loaded")?))
}

/// Solve the supply of one chip. The answer goes out as the event `supply-impedance` as soon as it
/// is known, and what to add is returned once that was solved in place too.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn run_supply_impedance(
    part: String,
    net: String,
    volts: f64,
    share: f64,
    amps: f64,
    up_to_hz: f64,
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<SupplyFix>, String> {
    let need = Need::asked(volts, share, amps, up_to_hz)?;
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel = Arc::clone(&state.cancel_flag);
    let doc = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?
        .doc
        .clone()
        .ok_or("no schematic loaded")?;
    let copper = board_facts(&state.rt).copper;
    tauri::async_runtime::spawn_blocking(move || {
        let load = loads(&doc)
            .into_iter()
            .find(|l| l.part == part && l.net == net)
            .ok_or("This chip is no longer on this supply")?;
        let found = work(&app, doc, copper, load, volts, need, &cancel);
        let end = if found.is_ok() { "Done" } else { STOPPED };
        emit_progress(&app, JOB, 100, 100, end, true);
        found
    })
    .await
    .map_err(|e| e.to_string())?
}

fn work(
    app: &AppHandle,
    doc: SchematicDocument,
    copper: Option<Arc<BoardCopper>>,
    load: Load,
    volts: f64,
    need: Need,
    cancel: &AtomicBool,
) -> Result<Vec<SupplyFix>, String> {
    let tell = |from: f64, to: f64, doing: &'static str| {
        move |share: f64| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let step = (from + share.clamp(0.0, 1.0) * (to - from)) as usize;
            emit_progress(app, JOB, step.clamp(1, 99), 100, doing, false);
            !cancel.load(Ordering::SeqCst)
        }
    };
    let same_board = |old: &Option<Arc<BoardCopper>>| match (old, &copper) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    let known = LAST.lock().ok().and_then(|last| {
        let l = last.as_ref()?;
        let same = l.load == load
            && l.volts.to_bits() == volts.to_bits()
            && same_board(&l.copper)
            && l.doc.components == doc.components
            && l.doc.pins == doc.pins
            && l.doc
                .nets
                .iter()
                .map(|n| &n.name)
                .eq(doc.nets.iter().map(|n| &n.name));
        same.then(|| Arc::clone(&l.supply))
    });
    let supply = if let Some(supply) = known {
        supply
    } else {
        let mut solving = tell(0.0, 50.0, "Solving the copper of the supply…");
        let supply = SupplyCopper::new(&doc, copper.as_deref(), &load, Some(volts), &mut solving)
            .map(|s| Arc::new(s.with_planes(copper.as_deref())))
            .ok_or(STOPPED)?;
        if let Ok(mut last) = LAST.lock() {
            *last = Some(Solved {
                doc,
                copper: copper.clone(),
                load,
                volts,
                supply: Arc::clone(&supply),
            });
        }
        supply
    };
    app.emit("supply-impedance", &supply.judge(need))
        .map_err(|e| e.to_string())?;
    let Some(copper) = copper.as_deref() else {
        return Ok(Vec::new());
    };
    let mut trying = tell(50.0, 100.0, "Trying more capacitors…");
    supply
        .improve(copper, need, &mut trying)
        .ok_or_else(|| STOPPED.to_string())
}
