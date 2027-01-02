//! Measure an agent program as it ships: how soon it answers, the memory it holds then, and how fast
//! it takes a file, gives it back, unpacks an archive and relays a stream, with the processor time it spends on each. The
//! sizes its build is tuned for were weighed against these numbers. Linux only.
//!
//! `buck2 run -c flotilla.release=true //drydock:drydock-agent-example-program_speed -- MIB PROGRAM...`
use drydock_agent::{Client, Endpoint, Fetch, FileOptions, InwardForward, Platform, Unpack};
use sha2::{Digest, Sha256};
use std::{
    io,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// How often each program is started and each transfer made. The best of each is printed.
const ROUNDS: usize = 5;

/// Processor time the process has used, in clock ticks of 10 ms.
fn ticks(pid: u32) -> io::Result<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields: Vec<&str> = stat.rsplit(')').next().unwrap_or_default().split_whitespace().collect();
    Ok(fields[11].parse::<u64>().unwrap_or(0) + fields[12].parse::<u64>().unwrap_or(0))
}
/// The lines of the process's status that say what memory it holds.
fn memory(pid: u32) -> io::Result<String> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let held = status.lines().filter(|line| ["VmRSS", "RssAnon", "RssFile"].iter().any(|name| line.starts_with(name)));
    Ok(held.map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join(", "))
}
/// A `.tar.gz` of `mib` MiB of this program's own code, and its digest. Each `round`'s is another.
fn archive(path: &Path, mib: usize, round: usize) -> io::Result<String> {
    let code = std::fs::read(std::env::current_exe()?)?;
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size((mib as u64) << 20);
    header.set_mode(0o644);
    header.set_mtime(round as u64);
    tar.append_data(&mut header, "code", code.iter().cycle().copied().take(mib << 20).collect::<Vec<_>>().as_slice())?;
    let archive = tar.into_inner()?.finish()?;
    std::fs::write(path, &archive)?;
    Ok(format!("{:x}", Sha256::digest(&archive)))
}
async fn start(program: &Path, directory: &Path) -> io::Result<(tokio::process::Child, Client, Duration)> {
    let socket = directory.join("agent.sock");
    let started = Instant::now();
    let child = tokio::process::Command::new(program)
        .arg("--store")
        .arg(directory.join("store"))
        .arg("--socket")
        .arg(&socket)
        .kill_on_drop(true)
        .spawn()?;
    loop {
        match tokio::net::UnixStream::connect(&socket).await {
            Ok(stream) => {
                let client = Client::connect_running(Box::new(stream), &Platform::current()).await?;
                return Ok((child, client, started.elapsed()));
            }
            Err(_) if started.elapsed() < Duration::from_secs(10) => tokio::time::sleep(Duration::from_micros(200)).await,
            Err(error) => return Err(error),
        }
    }
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mib: usize = args.next().and_then(|mib| mib.to_str()?.parse().ok()).expect("usage: program_speed MIB PROGRAM...");
    for program in args {
        let directory = tempfile::tempdir()?;
        let directory = directory.path();
        let source = directory.join("source");
        std::fs::write(&source, vec![7; mib << 20])?;
        // A packed program becomes another where it is run.
        let copy = directory.join("program");
        std::fs::copy(&program, &copy)?;
        let mut first = Duration::MAX;
        for _ in 0..ROUNDS * 4 {
            let (mut child, _, answered) = start(&copy, directory).await?;
            first = first.min(answered);
            child.kill().await?;
        }
        let (mut child, client, _) = start(&copy, directory).await?;
        let pid = child.id().ok_or_else(|| io::Error::other("the agent exited"))?;
        println!("{}: answers in {:.1} ms; {}", Path::new(&program).display(), first.as_secs_f64() * 1e3, memory(pid)?);
        let echo = directory.join("echo");
        let listener = tokio::net::UnixListener::bind(&echo)?;
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (mut from, mut to) = stream.split();
                let _ = tokio::io::copy(&mut from, &mut to).await;
            }
        });
        client.put_inward_forward(InwardForward { id: "echo".into(), endpoint: Endpoint::Unix(echo) }).await?;
        for what in ["upload", "download", "unpack", "relay there and back"] {
            let (mut best, mut used) = (Duration::MAX, 0);
            for round in 0..ROUNDS {
                let (packed, digest) = match what {
                    "unpack" => (directory.join("archive"), archive(&directory.join("archive"), mib, round)?),
                    _ => Default::default(),
                };
                let (began, before) = (Instant::now(), ticks(pid)?);
                match what {
                    "upload" => {
                        let content = tokio::fs::File::open(&source).await?;
                        client.write(&directory.join("uploaded"), content, &FileOptions::default()).await?;
                    }
                    "download" => {
                        client.read(&directory.join("uploaded")).await?.copy_to(&mut tokio::io::sink()).await?;
                    }
                    "unpack" => {
                        let content = tokio::fs::File::open(&packed).await?;
                        let length = content.metadata().await?.len();
                        let fetch = Fetch { sources: vec![drydock_agent::ArtifactSource::Push], unpack: Unpack::TarGz };
                        client.fetch_artifact_or_push(&digest, &fetch, length, content).await?;
                    }
                    _ => {
                        let (mut from, mut to) = tokio::io::split(client.open_inward("echo").await?);
                        let sent = tokio::spawn(async move {
                            let piece = vec![7; 64 << 10];
                            for _ in 0..mib << 4 {
                                to.write_all(&piece).await?;
                            }
                            to.shutdown().await
                        });
                        let mut piece = vec![0; 64 << 10];
                        while from.read(&mut piece).await? > 0 {}
                        sent.await??;
                    }
                }
                best = best.min(began.elapsed());
                used += ticks(pid)? - before;
            }
            let (rate, each) = (mib as f64 / best.as_secs_f64(), used as f64 * 10.0 / ROUNDS as f64 / mib as f64);
            println!("  {what}: {rate:.0} MiB/s, {each:.2} ms of processor time a MiB");
        }
        child.kill().await?;
        // An unpacked archive's directories are read-only, which would keep them from being removed.
        let artifacts = directory.join("store/artifacts");
        for artifact in std::fs::read_dir(&artifacts)? {
            std::fs::set_permissions(artifact?.path(), std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}
