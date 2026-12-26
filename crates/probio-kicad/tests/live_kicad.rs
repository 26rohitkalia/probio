//! The link to a KiCad that is running, end to end. It needs KiCad 9 or later with its API on and a
//! board open that may be changed, so it only runs when asked:
//!
//! `PROBIO_LIVE_BOARD=/path/to/a/copy.kicad_pcb cargo test -p probio-kicad --test live_kicad -- --ignored`
//!
//! It never saves. The board is put back as it was.

use std::path::PathBuf;
use std::time::Instant;

use probio_kicad::layout::read_layout;
use probio_kicad::live::Kicad;

/// Id and width of every straight track.
fn tracks(board: &str) -> Vec<(String, f64)> {
    let value = |block: &str, name: &str| {
        let rest = &block[block.find(name).unwrap() + name.len()..];
        rest[..rest.find(')').unwrap()]
            .trim()
            .trim_matches('"')
            .to_string()
    };
    let blocks = board.split("(segment").skip(1);
    blocks
        .map(|b| (value(b, "(uuid"), value(b, "(width").parse().unwrap()))
        .collect()
}

#[test]
#[ignore = "needs a running KiCad"]
fn a_running_kicad_is_read_selected_in_and_changed() {
    let file = PathBuf::from(std::env::var_os("PROBIO_LIVE_BOARD").expect("PROBIO_LIVE_BOARD"));
    let on_disk = std::fs::read(&file).unwrap();
    let (kicad, board) = Kicad::with_board(&file).unwrap();
    println!("KiCad {}", kicad.version().unwrap());

    let began = Instant::now();
    let text = kicad.text(&board).unwrap();
    println!("board of {} kB in {:?}", text.len() / 1024, began.elapsed());
    let layout = read_layout(&text).unwrap();
    let saved = read_layout(std::str::from_utf8(&on_disk).unwrap()).unwrap();
    assert_eq!(layout.tracks.len(), saved.tracks.len());
    assert_eq!(layout.footprints.len(), saved.footprints.len());

    // What is selected from here is what KiCad says is selected.
    let parts = layout.footprints.iter().take(2).map(|f| f.id.clone());
    let ids: Vec<String> = parts.collect();
    let began = Instant::now();
    assert_eq!(kicad.select(&board, &ids).unwrap(), 2);
    let mut found = kicad.selected(&board).unwrap().ids;
    println!("selected and asked in {:?}", began.elapsed());
    found.sort();
    let mut wanted = ids.clone();
    wanted.sort();
    assert_eq!(found, wanted);
    assert_eq!(
        kicad.select(&board, &["no such thing".into()]).unwrap_or(0),
        0
    );

    // A new width is in the open board, and not in the file.
    let (id, before) = tracks(&text).swap_remove(0);
    let width = || {
        let all = tracks(&kicad.text(&board).unwrap());
        all.into_iter().find(|t| t.0 == id).unwrap().1
    };
    let set = |mm: f64| kicad.set_widths(&board, &[(id.clone(), mm)], "Probio test");
    set(before + 0.1).unwrap();
    let after = width();
    set(before).unwrap();
    assert!((after - before - 0.1).abs() < 1e-6, "{before} {after}");
    assert!((width() - before).abs() < 1e-6);
    assert_eq!(std::fs::read(&file).unwrap(), on_disk);
    kicad.select(&board, &[]).unwrap();
}
