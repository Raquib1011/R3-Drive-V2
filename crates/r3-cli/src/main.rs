use std::{net::SocketAddr, path::PathBuf};

use clap::Parser;
use r3_core::{
    server::{self, AppState},
    share::Share,
};

/// R3-Drive-V2 development CLI: share one folder from the terminal.
#[derive(Parser)]
#[command(name = "r3", version)]
struct Args {
    /// Folder to share
    #[arg(long)]
    folder: PathBuf,

    /// Name other devices will see
    #[arg(long)]
    name: String,

    /// Address to listen on. Only localhost is allowed until password
    /// authentication exists (step 2).
    #[arg(long, default_value = "127.0.0.1:7878")]
    bind: SocketAddr,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    if !args.bind.ip().is_loopback() {
        return Err("network binding is disabled until password auth is implemented (step 2)".into());
    }

    let share = Share::new(args.name, &args.folder)?;
    println!("Sharing \"{}\" (id {})", share.name, share.id);

    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    let addr = listener.local_addr()?;
    println!("Listening on http://{addr}");
    println!("Open http://{addr}/api/shares in your browser. Ctrl+C to stop.");

    server::serve(listener, AppState::new(vec![share])).await?;
    Ok(())
}
