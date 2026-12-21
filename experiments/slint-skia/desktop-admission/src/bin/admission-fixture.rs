//! Test child: no UI, no sockets, no service behavior.
use polaris_desktop_admission_proof::{try_acquire, AdmissionError};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    process::ExitCode,
};

fn publish(value: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{value}")?;
    stdout.flush()
}

fn run() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let Some(profile) = args.next().map(PathBuf::from) else {
        return Ok(ExitCode::from(64));
    };
    if args.next().is_some() {
        return Ok(ExitCode::from(64));
    }
    // The orchestration pipe is solely for the cross-process test; 'ARMED'
    // means no lock attempt yet, 'OWNED' only means lease acquired.
    publish("ARMED")?;
    let mut input = io::stdin().lock();
    let mut signal = String::new();
    if input.read_line(&mut signal)? == 0 || signal != "go\n" {
        return Ok(ExitCode::from(64));
    }
    match try_acquire(&profile) {
        Ok(lease) => {
            publish("OWNED")?;
            signal.clear();
            input.read_line(&mut signal)?;
            drop(lease);
            Ok(ExitCode::SUCCESS)
        }
        Err(AdmissionError::Contended) => {
            publish("BUSY")?;
            Ok(ExitCode::from(75))
        }
        Err(AdmissionError::Unsupported) => {
            publish("UNSUPPORTED")?;
            Ok(ExitCode::from(69))
        }
        Err(error) => {
            eprintln!("{error}");
            publish("REJECTED")?;
            Ok(ExitCode::from(77))
        }
    }
}

fn main() -> ExitCode {
    run().unwrap_or_else(|err| {
        eprintln!("{err}");
        ExitCode::from(74)
    })
}
