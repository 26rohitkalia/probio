//! What the user knows about nets, parts and the board, kept in `probio.toml` beside the project.

use std::collections::BTreeMap;

use probio_kicad::{About, Assumptions, Figure, ProbioConfig};
use tauri::State;

use super::analyses::limits_file;
use crate::state::{AppRuntimeState, DesktopRuntime};

/// From the file, so that edits made outside the app count. A built-in circuit has none.
pub(super) fn read(rt: &DesktopRuntime) -> Result<Assumptions, String> {
    match limits_file(rt) {
        Some(file) if file.is_file() => ProbioConfig::load(&file)
            .map(|c| c.assumptions)
            .map_err(|e| format!("{} can't be read: {e}", file.display())),
        Some(_) => Ok(Assumptions::default()),
        None => Ok(rt.assumptions.clone()),
    }
}

/// All assumptions, and those that can't be used.
#[tauri::command]
pub fn load_assumptions(
    state: State<'_, AppRuntimeState>,
) -> Result<(Assumptions, Vec<String>), String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let all = read(&rt)?;
    let faults = all.faults();
    Ok((all, faults))
}

/// Say figures of a net, a part or the board, or forget those that are null.
#[tauri::command]
pub fn set_assumption(
    net: Option<String>,
    part: Option<String>,
    figures: BTreeMap<String, Option<Figure>>,
    state: State<'_, AppRuntimeState>,
) -> Result<(Assumptions, Vec<String>), String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let about = match (&net, &part) {
        (Some(n), _) => About::Net(n),
        (None, Some(p)) => About::Part(p),
        (None, None) => About::Board,
    };
    store(&mut rt, about, figures)
}

fn store(
    rt: &mut DesktopRuntime,
    about: About,
    figures: BTreeMap<String, Option<Figure>>,
) -> Result<(Assumptions, Vec<String>), String> {
    for (name, f) in &figures {
        if let Some(f) = f {
            f.check(name)?;
        }
    }
    let before = read(rt)?;
    let mut all = before.clone();
    for (name, f) in figures {
        all.set(about, &name, f);
    }
    if all != before {
        if let Some(file) = limits_file(rt) {
            ProbioConfig::save_assumptions(&file, &all)
                .map_err(|e| format!("{} can't be written: {e}", file.display()))?;
        }
    }
    rt.assumptions = all.clone();
    let faults = all.faults();
    Ok((all, faults))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn they_are_kept_in_the_project_and_nonsense_is_refused() {
        let dir = std::env::temp_dir().join(format!("probio_assumed_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut rt = DesktopRuntime {
            current_path: Some(dir.join("board.kicad_sch")),
            ..DesktopRuntime::default()
        };
        let say = |name: &str, f| BTreeMap::from([(name.to_string(), f)]);
        // Forgetting what was never said leaves no file behind.
        store(&mut rt, About::Board, say("air_c", None)).unwrap();
        assert!(!dir.join("probio.toml").exists());
        store(
            &mut rt,
            About::Part("U3"),
            say("watts", Some(Figure::Number(0.8))),
        )
        .unwrap();
        for (name, f) in [("watts", -1.0), ("nothing", 1.0), ("cable", 1.0)] {
            let wrong = say(name, Some(Figure::Number(f)));
            assert!(store(&mut rt, About::Part("U3"), wrong).is_err());
        }
        let again = DesktopRuntime {
            current_path: rt.current_path.clone(),
            ..DesktopRuntime::default()
        };
        assert_eq!(
            read(&again).unwrap().number(About::Part("U3"), "watts"),
            Some(0.8)
        );
        store(&mut rt, About::Part("U3"), say("watts", None)).unwrap();
        assert_eq!(read(&rt).unwrap(), Assumptions::default());
        // A built-in circuit keeps them until another is opened.
        let mut demo = DesktopRuntime::default();
        store(
            &mut demo,
            About::Board,
            say("air_c", Some(Figure::Number(40.0))),
        )
        .unwrap();
        assert_eq!(
            read(&demo).unwrap().number(About::Board, "air_c"),
            Some(40.0)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
