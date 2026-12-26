//! What a pair goes through after its last pad: a connector or cable, as its Touchstone file says.

use std::path::Path;
use std::sync::Arc;

use probio_field::measured::Measured;
use probio_field::touchstone::{ports_of, Touchstone};
use probio_field::Complex64;

use super::BoardCopper;

/// Larger files are no connector.
const MOST_BYTES: u64 = 64 << 20;

pub(super) struct FarEnd {
    pub file: String,
    pub data: Arc<Measured>,
}

fn name_of(stored: &str) -> String {
    let name = Path::new(stored).file_name();
    name.map_or_else(|| stored.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Name and text of a file whose path is relative to the project.
pub(super) fn read_stored(copper: &BoardCopper, stored: &str) -> Result<(String, String), String> {
    let folder = copper.file.as_ref().and_then(|f| f.0.parent());
    let path = folder.map_or_else(|| Path::new(stored).to_path_buf(), |f| f.join(stored));
    let file = name_of(stored);
    let size = std::fs::metadata(&path).map_err(|_| format!("{file} is not there"))?;
    if size.len() > MOST_BYTES {
        return Err(format!("{file} is larger than 64 MB"));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{file}: {e}"))?;
    // Comments may be in any encoding.
    Ok((file, String::from_utf8_lossy(&bytes).into_owned()))
}

impl FarEnd {
    /// `stored` is relative to the project. An error is for the user to read.
    pub fn open(copper: &BoardCopper, stored: &str) -> Result<Self, String> {
        let file = name_of(stored);
        let ports = ports_of(&file);
        if ports.is_none() && !file.to_ascii_lowercase().ends_with(".ts") {
            return Err(format!("{file} is not a Touchstone file (.s2p, .s4p, .ts)"));
        }
        let (file, text) = read_stored(copper, stored)?;
        let data = Touchstone::read(&text, ports)
            .and_then(|t| Measured::new(&t))
            .map_err(|e| format!("{file}: {e}"))?;
        let is_through = data.ports() == 2 || data.sides().is_some();
        if !is_through {
            return Err(format!(
                "{file} has {} ports. A pair needs two for each half, or four with two ways through",
                data.ports()
            ));
        }
        Ok(Self {
            file,
            data: Arc::new(data),
        })
    }

    /// What gets through of a signal between both halves.
    pub fn through(&self, ghz: f64) -> f64 {
        let s = self
            .data
            .scattering(Complex64::new(0.0, std::f64::consts::TAU * ghz));
        self.data.sides().map_or_else(
            || s[(1, 0)].norm(),
            |[a, b, c, d]| ((s[(c, a)] - s[(c, b)] - s[(d, a)] + s[(d, b)]) / 2.0).norm(),
        )
    }
}
