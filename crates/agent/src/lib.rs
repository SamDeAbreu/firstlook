//! `gridscope agent --stdio` (milestone 3): serves the Gridscope protocol on
//! stdin/stdout, reading files where it runs. CPU-only: rendering happens
//! on the client.

/// Entry point for the `agent` subcommand.
pub fn run_stdio() -> Result<(), String> {
    Err(format!(
        "gridscope {} agent: remote mode arrives in milestone 3",
        gridscope_core::VERSION
    ))
}
