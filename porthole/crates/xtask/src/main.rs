use clap::{Parser, Subcommand, ValueEnum};
use xtask::macos_bundle::{self, BundleOptions};

#[derive(Debug, Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Bundle(BundleArgs),
}

#[derive(Debug, Parser)]
#[command(about = "Build a platform app bundle")]
struct BundleArgs {
    #[arg(long, value_enum, help = "Platform bundle to build")]
    platform: Platform,
    #[arg(long, help = "Build release profile instead of debug")]
    release: bool,
    #[arg(
        long,
        help = "Skip builds and rebuild/sign the app bundle from existing binaries (including jackstay-bridge)"
    )]
    refresh: bool,
    #[arg(
        long,
        help = "Signing identity to use, by its whole name, in place of Change Direction Ltd's Developer ID"
    )]
    sign: Option<String>,
    #[arg(
        long,
        conflicts_with = "sign",
        help = "Assemble an unsigned candidate for central signing; not installable"
    )]
    unsigned: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum Platform {
    Macos,
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Bundle(args) => match args.platform {
            Platform::Macos => macos_bundle::run(BundleOptions {
                release: args.release,
                refresh: args.refresh,
                sign: args.sign,
                unsigned: args.unsigned,
            }),
        },
    };

    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
