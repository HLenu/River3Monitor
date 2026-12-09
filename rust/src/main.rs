use river3_monitor::{monitor::{Monitor, Policy}, replay};
use std::io::{self, BufRead, Write};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.is_empty() || args == ["--help"] {
        println!("river3-monitor replay [--simulate-shutdown]\nRead the timestamped CSV trace from stdin. No device or OS commands are invoked.");
        return Ok(());
    }
    if args != ["replay"] && args != ["replay", "--simulate-shutdown"] {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected replay [--simulate-shutdown]").into());
    }
    let policy = Policy { simulate_shutdown: args.len() == 2, ..Policy::default() };
    let mut monitor = Monitor::new(policy).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let mut out = io::stdout().lock();
    for (i, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() || line.trim_start().starts_with('#') { continue; }
        let (now, channel, hb, m) = replay::parse(&line)
            .map_err(|e| io::Error::new(e.kind(), format!("line {}: {e}", i + 1)))?;
        let s = monitor.tick(channel, m, now, hb).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if let Some(event) = s.event { eprintln!("event: {event:?}"); }
        if let Some(intent) = s.intent { eprintln!("simulation: {intent:?}"); monitor.acknowledge_simulation(intent); }
        writeln!(out, "{}", replay::status(&s, now))?;
        out.flush()?;
    }
    Ok(())
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e}"); std::process::ExitCode::FAILURE }
    }
}
