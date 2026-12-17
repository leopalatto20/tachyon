use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;
use tachyon_cli::config::CliEnv;
use tachyon_cli::error::{EXIT_USAGE_OR_CONFIG_ERROR, write_error};
use tachyon_cli::output::OutputStyle;
use tachyon_cli::{Cli, run};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let mut stdout = io::stdout().lock();
            let mut stderr = io::stderr().lock();
            return match err.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    let _ = write!(stdout, "{err}");
                    ExitCode::SUCCESS
                }
                _ => {
                    let _ = write!(stderr, "{err}");
                    ExitCode::from(EXIT_USAGE_OR_CONFIG_ERROR)
                }
            };
        }
    };

    let env = CliEnv::from_process();
    let stdout_is_tty = io::stdout().is_terminal();
    let style = OutputStyle::new(cli.json, stdout_is_tty, env.no_color_enabled());

    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

    match run(cli, &env, style, &mut stdout).await {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let _ = write_error(&mut stderr, &error);
            ExitCode::from(error.exit_code())
        }
    }
}
