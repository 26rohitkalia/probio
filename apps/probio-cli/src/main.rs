//! Headless CLI & hardware CI gate (`probio doctor | check | run | verify`).

fn main() {
    println!(
        "Probio CLI {} — KiCad-native SPICE simulation & verification workbench",
        env!("CARGO_PKG_VERSION")
    );
}
