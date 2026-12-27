mod ai;
mod app;
mod checks;
mod files;
mod host;
mod limits;
mod mule;
mod pom;
mod runtime;
mod ui;
mod yaml;

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use ring::rand::{SecureRandom, SystemRandom};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version)]
struct Args {
    #[arg(long, default_value = ".")]
    workdir: PathBuf,
    #[arg(long,value_parser=clap::value_parser!(u64).range(1..=600))]
    seconds: Option<u64>,
    #[arg(long,value_parser=clap::value_parser!(u64).range(1..=1024))]
    memory_mib: Option<u64>,
    /// Fuel allowance per script invocation, including each scripts.run call
    #[arg(long,value_parser=clap::value_parser!(u64).range(1..))]
    fuel: Option<u64>,
    #[command(subcommand)]
    cmd: Command,
}
#[derive(Subcommand, Clone)]
enum Command {
    Generate {
        task: String,
    },
    Run {
        script: String,
        /// JSON value passed to main(args)
        #[arg(long)]
        args: Option<String>,
    },
    Test {
        script: String,
    },
    List,
    Drafts,
    Resume {
        name: String,
    },
    /// Import legacy scripts, configuration and statistics without overwriting files
    Migrate,
    Tui,
}
fn random() -> Result<u64> {
    let mut b = [0; 8];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| anyhow::anyhow!("随机数不可用"))?;
    Ok(u64::from_le_bytes(b))
}
fn main() -> Result<()> {
    let args = Args::parse();
    let dir = app::private_dir()?;
    ai::init_prompt(&dir)?;
    let mut config = ai::Config::load(&dir)?;
    let limits = &mut config.limits;
    limits.seconds = args.seconds.unwrap_or(limits.seconds);
    limits.memory_mib = args.memory_mib.unwrap_or(limits.memory_mib);
    limits.fuel = args.fuel.unwrap_or(limits.fuel);
    let settings = app::Settings {
        library: app::library_dir()?,
        dir,
        config,
        root: args.workdir,
    };
    match args.cmd {
        Command::Drafts => {
            for name in settings.drafts()? {
                println!("{}", settings.config.clean(&name))
            }
        }
        Command::Migrate => println!("已导入 {} 个文件", settings.migrate()?),
        Command::List => {
            for name in settings.list()? {
                println!("{}", settings.config.clean(&name))
            }
        }
        Command::Tui => ui::tui(settings)?,
        command => ensure!(ui::cli(settings, command)?, "任务失败"),
    }
    Ok(())
}
