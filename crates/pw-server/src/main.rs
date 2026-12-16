use clap::{Parser, Subcommand};
use pw_core::{clock::SystemClock, rng::os_rng, uuid::Uuid};
use pw_server::{Config, Failure, Server};
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(version)]
struct Args {
    #[arg(
        long,
        global = true,
        env = "PW_SERVER_DATA_DIR",
        default_value = "/var/lib/1e9pw"
    )]
    data_dir: PathBuf,
    #[arg(
        long,
        global = true,
        env = "PW_SERVER_LISTEN",
        default_value = "127.0.0.1:8787"
    )]
    listen: SocketAddr,
    /// 附件总量上限（GiB），超出时上传返回 507
    #[arg(
        long,
        global = true,
        env = "PW_SERVER_BLOB_QUOTA_GIB",
        default_value_t = 20
    )]
    blob_quota_gib: u64,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Serve,
    Init,
    #[command(subcommand)]
    Device(Device),
    #[command(subcommand)]
    Share(Share),
    Stats,
}

#[derive(Subcommand)]
enum Device {
    Ls,
    Approve { code: String },
    Revoke { id: Uuid },
}

#[derive(Subcommand)]
enum Share {
    Ls,
    Revoke { member_id: Uuid },
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let args = Args::parse();
    let config = Config {
        blob_quota: args.blob_quota_gib.saturating_mul(1 << 30),
        ..Config::default()
    };
    let s = Server::open_with(&args.data_dir, config, Arc::new(SystemClock), os_rng())?;
    match args.command {
        Command::Serve => {
            let listener = TcpListener::bind(args.listen).await?;
            let cleaner = s.clone();
            tokio::spawn(async move {
                let mut timer = tokio::time::interval(Duration::from_secs(3600));
                loop {
                    timer.tick().await;
                    if cleaner.cleanup().await.is_err() {
                        eprintln!("定期清理失败，下个周期重试");
                    }
                }
            });
            s.serve(listener).await?;
        }
        Command::Init => println!("{}", s.init().await?),
        Command::Device(command) => match command {
            Device::Ls => {
                for d in s.devices(None).await?.devices {
                    println!(
                        "{}\t{}\t{}\t{}",
                        d.id,
                        d.name,
                        d.platform.as_str(),
                        d.created_at.to_rfc3339()
                    );
                }
            }
            Device::Approve { code } => s.approve(None, code).await?,
            Device::Revoke { id } => s.revoke(id).await?,
        },
        Command::Share(Share::Ls) => {
            for line in s.share_list().await? {
                println!("{line}");
            }
        }
        Command::Share(Share::Revoke { member_id }) => s.share_revoke(member_id).await?,
        Command::Stats => println!("{}", s.stats().await?),
    }
    Ok(())
}
