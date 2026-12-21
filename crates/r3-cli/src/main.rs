use std::{
    io::Write,
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

use clap::{Parser, Subcommand};
use r3_core::{
    client::{fetch_fingerprint, Client},
    discovery::{self, lan_ips},
    downloads::{pick_destination, safe_file_name},
    kdf,
    known::KnownServers,
    portable,
    server::{serve_tls, AppState},
    share::Share,
    tls::{format_fingerprint, Fingerprint, TlsIdentity},
};

type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

/// R3-Drive-V2: share folders between computers on the same local network.
#[derive(Parser)]
#[command(name = "r3", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Share a folder on the local network (asks for a password)
    Serve {
        /// Folder to share
        #[arg(long)]
        folder: PathBuf,
        /// Name other devices will see
        #[arg(long)]
        name: String,
        /// Address to listen on (default: all network interfaces)
        #[arg(long, default_value = "0.0.0.0:7878")]
        bind: SocketAddr,
    },
    /// Find R3-Drive servers on the local network
    Find,
    /// Check a server's fingerprint and remember it as trusted
    Trust {
        /// Server address, e.g. 192.168.1.20 or 192.168.1.20:7878
        addr: String,
    },
    /// Forget a trusted server
    Untrust { addr: String },
    /// List the shares on a trusted server
    Shares { addr: String },
    /// List a folder inside a share (asks for the share password)
    Ls {
        addr: String,
        share: String,
        #[arg(default_value = "")]
        path: String,
    },
    /// Download a file; re-running continues a partial download
    Get {
        addr: String,
        share: String,
        /// Path of the file inside the share, e.g. "Movies/film.mkv"
        path: String,
        /// Where to save it (default: r3-downloads/ next to this program)
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> AnyResult<()> {
    match cli.cmd {
        Cmd::Serve { folder, name, bind } => serve(folder, name, bind).await,
        Cmd::Find => find().await,
        Cmd::Trust { addr } => trust(&addr).await,
        Cmd::Untrust { addr } => untrust(&addr),
        Cmd::Shares { addr } => {
            let client = trusted_client(&addr)?;
            for s in client.shares().await? {
                println!("{}", printable(&s.name));
            }
            Ok(())
        }
        Cmd::Ls { addr, share, path } => ls(&addr, &share, &path).await,
        Cmd::Get { addr, share, path, out } => get(&addr, &share, &path, out).await,
    }
}

// ---------- serve ----------

async fn serve(folder: PathBuf, name: String, bind: SocketAddr) -> AnyResult<()> {
    let password = new_password()?;
    println!("Hashing password...");
    let share = Share::new(name, &folder, &password)?;
    drop(password);

    let data = portable::data_dir()?;
    let identity = TlsIdentity::load_or_create(&data)?;
    let fp = identity.fingerprint();
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let port = listener.local_addr()?.port();

    println!();
    println!("Sharing \"{}\"", share.name);
    println!();
    println!("Certificate fingerprint (others compare this when they run `r3 trust`):");
    print_fingerprint(&fp);
    println!();
    if bind.ip().is_unspecified() {
        let ips = lan_ips();
        if ips.is_empty() {
            println!("Listening on port {port}. Run `ipconfig` to find this PC's address.");
        } else {
            println!("Other computers connect with:");
            for ip in ips {
                println!("    r3 trust {ip}:{port}");
            }
        }
    } else {
        println!("Listening on {bind}");
    }
    println!();
    println!("Tell people the password in person. This app never shows or sends it.");
    println!("If Windows asks about the firewall, allow access on Private networks only.");
    println!("Ctrl+C to stop.");

    let announcement = discovery::Announcement {
        port,
        fingerprint: format_fingerprint(&fp),
        shares: vec![share.name.clone()],
    };
    tokio::spawn(async move {
        if let Err(e) = discovery::respond(announcement).await {
            eprintln!("(LAN discovery unavailable: {e})");
        }
    });
    serve_tls(listener, AppState::new(vec![share], fp), identity.server_config()?).await?;
    Ok(())
}

async fn find() -> AnyResult<()> {
    println!("Searching the local network...");
    let found = discovery::discover(Duration::from_millis(1500)).await?;
    if found.is_empty() {
        println!("No servers found. Make sure sharing is on and the firewall allows R3-Drive.");
    }
    let k = known()?;
    for f in found {
        let trusted = k.get(&f.addr.to_string()).map(|fp| format_fingerprint(&fp)) == Some(f.fingerprint.clone());
        println!(
            "{}  [{}]{}",
            f.addr,
            printable(&f.shares.join(", ")),
            if trusted { "  (trusted)" } else { "  (run: r3 trust ...)" }
        );
    }
    Ok(())
}

fn new_password() -> AnyResult<String> {
    loop {
        let a = rpassword::prompt_password("Choose a share password: ")?;
        if let Err(e) = kdf::check_password(&a) {
            eprintln!("{e}");
            continue;
        }
        let b = rpassword::prompt_password("Repeat password: ")?;
        if a == b {
            return Ok(a);
        }
        eprintln!("Passwords don't match, try again.");
    }
}

fn print_fingerprint(fp: &Fingerprint) {
    let text = format_fingerprint(fp);
    let groups: Vec<&str> = text.split(':').collect();
    for line in groups.chunks(8) {
        println!("    {}", line.join(":"));
    }
}

// ---------- client side ----------

fn parse_addr(s: &str) -> AnyResult<SocketAddr> {
    discovery::parse_addr(s)
        .ok_or_else(|| format!("\"{s}\" is not an address like 192.168.1.20 or 192.168.1.20:7878").into())
}

fn known() -> AnyResult<KnownServers> {
    Ok(KnownServers::load(&portable::data_dir()?)?)
}

fn trusted_client(addr: &str) -> AnyResult<Client> {
    let addr = parse_addr(addr)?;
    let fp = known()?
        .get(&addr.to_string())
        .ok_or_else(|| format!("{addr} is not trusted yet. Run: r3 trust {addr}"))?;
    Ok(Client::new(addr, fp))
}

async fn trust(addr: &str) -> AnyResult<()> {
    let addr = parse_addr(addr)?;
    let fp = fetch_fingerprint(addr).await?;
    println!("Fingerprint of {addr}:");
    print_fingerprint(&fp);
    println!();
    println!("Compare it with the fingerprint shown on the sharing computer.");
    print!("Do they match exactly? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes") {
        let mut k = known()?;
        k.insert(&addr.to_string(), &fp);
        k.save()?;
        println!("Trusted {addr}.");
    } else {
        println!("Not trusted. Nothing was saved.");
    }
    Ok(())
}

fn untrust(addr: &str) -> AnyResult<()> {
    let addr = parse_addr(addr)?;
    let mut k = known()?;
    if k.remove(&addr.to_string()) {
        k.save()?;
        println!("Forgot {addr}.");
    } else {
        println!("{addr} was not trusted.");
    }
    Ok(())
}

async fn login(client: &Client, share: &str) -> AnyResult<r3_core::client::Session> {
    let info = client.find_share(share).await.map_err(|_| format!("no share named \"{share}\""))?;
    let password = rpassword::prompt_password(format!("Password for \"{}\": ", info.name))?;
    Ok(client.login(info.id, &password).await?)
}

async fn ls(addr: &str, share: &str, path: &str) -> AnyResult<()> {
    let client = trusted_client(addr)?;
    let session = login(&client, share).await?;
    for e in client.list(&session, path).await? {
        if e.is_dir {
            println!("{:>10}  {}/", "<DIR>", printable(&e.name));
        } else {
            println!("{:>10}  {}", human(e.size), printable(&e.name));
        }
    }
    client.logout(session).await.ok();
    Ok(())
}

async fn get(addr: &str, share: &str, path: &str, out: Option<PathBuf>) -> AnyResult<()> {
    let client = trusted_client(addr)?;
    let file_name = safe_file_name(path).ok_or("that path has no usable file name")?;
    let session = login(&client, share).await?;
    // A folder: "name", or "name (1)" etc. so nothing is overwritten; an
    // unfinished download of the same file continues. A file path: used as
    // given (an existing file there is not replaced).
    let source = client.source_id(session.share_id, path);
    let pick = |dir: PathBuf| pick_destination(&dir, &file_name, &source, |_| false);
    let dest = match out {
        Some(p) if p.is_dir() => pick(p),
        Some(p) => Some(p),
        None => pick(portable::downloads_dir()?),
    }
    .ok_or("too many files with that name already")?;

    let started = Instant::now();
    let mut last = Instant::now() - Duration::from_secs(1);
    let size = client
        .download(&session, path, &dest, |done, total| {
            if last.elapsed() < Duration::from_millis(250) {
                return;
            }
            last = Instant::now();
            match total {
                Some(t) if t > 0 => eprint!("\r{} / {} ({}%)   ", human(done), human(t), done * 100 / t),
                _ => eprint!("\r{}   ", human(done)),
            }
        })
        .await?;
    eprintln!();
    println!("Saved {} to {} in {:.1}s", human(size), dest.display(), started.elapsed().as_secs_f64());
    client.logout(session).await.ok();
    Ok(())
}

/// Names from the network, with control characters (terminal escape codes)
/// replaced, so they can't change what the console shows.
fn printable(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}
