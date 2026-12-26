//! `probio library`: the parts of a SPICE model library, and whether ngspice can simulate them.

use std::fmt::Write as _;
use std::path::Path;

use probio_sim::vendor::{Library, PartCheck, PartInfo};
use probio_sim::{discover_environment, WarmWorkerClient};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub part: PartInfo,
    /// Why it can't be simulated.
    pub problem: Option<String>,
    /// Read by ngspice, but without an operating point when it is alone and has no supply.
    pub unsettled: bool,
    /// Parameters of its models that do nothing in ngspice.
    pub ignored: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub file: String,
    /// False without ngspice: then the parts were translated but not solved.
    pub solved: bool,
    pub parts: Vec<Row>,
}

pub fn report(
    path: &Path,
    part: Option<&str>,
    may_read: &dyn Fn(&Path) -> bool,
) -> Result<Report, String> {
    let library = Library::open(path, None, may_read).map_err(|e| e.to_string())?;
    let parts = match part {
        Some(name) => vec![library
            .info(name)
            .ok_or(format!("`{name}` is not in {}", library.file()))?],
        None => library.catalogue(),
    };
    if parts.is_empty() {
        return Err(format!("{} has no `.subckt` or `.model`", library.file()));
    }
    let env = discover_environment();
    let mut worker = env
        .worker_bin_path
        .zip(env.libngspice_path)
        .and_then(|(worker, lib)| WarmWorkerClient::spawn(worker, Some(lib)).ok());
    Ok(Report {
        file: library.file().to_string(),
        solved: worker.is_some(),
        parts: parts
            .into_iter()
            .map(|part| {
                let PartCheck {
                    problem,
                    unsettled,
                    ignored,
                    ..
                } = library.check(&part.name, worker.as_mut());
                Row {
                    part,
                    problem,
                    unsettled,
                    ignored,
                }
            })
            .collect(),
    })
}

pub fn print(report: &Report) {
    for row in &report.parts {
        let part = &row.part;
        let state = if row.problem.is_some() { "NO " } else { "ok " };
        let mut pins = part.pins.join(" ");
        if !part.optional.is_empty() {
            let _ = write!(pins, " [{}]", part.optional.join(" "));
        }
        println!("{state} {:<24} {:<7} {pins}", part.name, part.kind);
        if let Some(problem) = &row.problem {
            println!("    {problem}");
        }
        if row.unsettled {
            println!("    read, but not solved alone and without a supply");
        }
        if !row.ignored.is_empty() {
            println!(
                "    no effect in ngspice: {}",
                row.ignored.join(", ").to_uppercase()
            );
        }
    }
    let good = report.parts.iter().filter(|r| r.problem.is_none()).count();
    println!(
        "\n{good} of {} parts can be simulated{}",
        report.parts.len(),
        if report.solved {
            ""
        } else {
            " (translated only: ngspice was not found)"
        }
    );
}
