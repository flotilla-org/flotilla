use std::{
    env,
    fs::{self, Permissions},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

use rigging_ssh::Target;
use tempfile::{Builder, TempDir};
use tokio::{net::TcpStream, time::sleep};

pub struct Sshd {
    _child: ChildGuard,
    pub directory: TempDir,
    pub target: Target,
}

impl Sshd {
    pub async fn start() -> Self {
        let directory = Builder::new().prefix("tssh-").permissions(Permissions::from_mode(0o700)).tempdir().expect("fixture directory");
        let root = directory.path();
        for key in ["host", "client"] {
            assert!(
                Command::new("ssh-keygen")
                    .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                    .arg(root.join(key))
                    .status()
                    .expect("ssh-keygen")
                    .success()
            );
        }
        fs::copy(root.join("client.pub"), root.join("authorized_keys")).expect("authorize the client");
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback port");
        let port = listener.local_addr().expect("listen address").port();
        drop(listener);
        let user = String::from_utf8(Command::new("id").arg("-un").output().expect("fixture username").stdout).expect("username UTF8");
        let config = format!(
            "ListenAddress 127.0.0.1\nPort {port}\nHostKey {}/host\nAuthorizedKeysFile {}/authorized_keys\nSubsystem sftp internal-sftp\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nPidFile {}/pid\n",
            root.display(),
            root.display(),
            root.display()
        );
        fs::write(root.join("config"), config).expect("sshd config");
        let host_key = fs::read_to_string(root.join("host.pub")).expect("host public key").trim().to_owned();
        let binary = env::var_os("TENDER_TEST_SSHD").map(PathBuf::from).unwrap_or_else(|| "/usr/sbin/sshd".into());
        let mut child = ChildGuard(
            Command::new(binary)
                .args(["-D", "-e", "-f"])
                .arg(root.join("config"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .expect("local sshd (set TENDER_TEST_SSHD if needed)"),
        );
        for _ in 0..100 {
            assert!(child.0.try_wait().expect("sshd status").is_none(), "sshd fixture exited");
            if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                return Self {
                    target: Target::Pinned {
                        host: "127.0.0.1".into(),
                        port,
                        user: user.trim().into(),
                        host_key,
                        identity_file: root.join("client"),
                    },
                    directory,
                    _child: child,
                };
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("sshd fixture startup deadline")
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
