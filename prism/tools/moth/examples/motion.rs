//! Trusted local study. The caller supplies a fresh path inside a private directory.
#[cfg(unix)]
fn main() -> std::io::Result<()> {
    let listener =
        std::os::unix::net::UnixListener::bind(std::env::args_os().nth(1).expect("socket"))?;
    for stream in listener.incoming() {
        if let Err(err) = moth::peer::serve(stream?) {
            eprintln!("{err}");
        }
    }
    Ok(())
}
#[cfg(not(unix))]
fn main() {
    eprintln!("This local study needs Unix domain sockets");
}
