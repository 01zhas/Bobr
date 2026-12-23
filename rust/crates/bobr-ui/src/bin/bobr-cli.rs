//! The command line of the Bobr client, see `bobr-cli help`.

fn main() -> std::process::ExitCode {
    bobr_ui::cli::main(std::env::args_os().skip(1))
}
