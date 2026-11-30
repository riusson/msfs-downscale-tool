use std::{env, process::ExitCode};

use msfs_downscale::models::SCHEMA_VERSION;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => print_help(),
        [arg] if arg == "--help" || arg == "-h" => print_help(),
        [arg] if arg == "--version" || arg == "-V" => {
            println!("msfs-downscale {}", env!("CARGO_PKG_VERSION"));
        }
        _ => {
            eprintln!("Invalid arguments. Run msfs-downscale --help for usage.");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

fn print_help() {
    println!(
        "MSFS downscaler bootstrap (inventory and plan schema {SCHEMA_VERSION:?})\n\
         Usage: msfs-downscale [--help | --version]"
    );
}
