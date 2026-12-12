//! What the host and the guest's PID 1 agree on: where drydock's tools sit in
//! the guest, the per-VM configuration the init reads from the kernel command
//! line, and the options the guest kernel must have built in.
//!
//! The guest has no network device, so Firecracker's MMDS (which needs one)
//! cannot carry configuration. The kernel command line does: each setting is
//! one `drydock.<key>=<value>` parameter. The kernel leaves dotted parameters
//! it does not know to `/proc/cmdline` alone and passes them to no process, so
//! the init reads them there once it has mounted `/proc`.
use std::fmt;

/// The init, booted with `init=`. The kernel panics if it cannot exec it.
pub const INIT_PATH: &str = "/opt/drydock/drydock-init";
/// The agent the init starts and restarts.
pub const AGENT_PATH: &str = "/opt/drydock/drydock-agent";
/// The agent's Unix socket inside the guest.
pub const AGENT_SOCKET: &str = "/run/drydock/agent.sock";
/// Directories the base image carries for the init's mounts before the root
/// is writable: the base again (the overlay's lower layer), the writable
/// drive, the overlay root being assembled, and the data drive.
pub const MOUNT_DIRECTORIES: [&str; 5] =
    ["/opt/drydock/mnt", "/opt/drydock/mnt/lower", "/opt/drydock/mnt/upper", "/opt/drydock/mnt/root", "/opt/drydock/mnt/data"];

/// Firecracker's limit on the whole kernel command line, the parameters it
/// appends included (`CMDLINE_MAX_SIZE` in its x86_64 `layout.rs`).
pub const COMMAND_LINE_LIMIT: usize = 2048;
/// What Firecracker appends on x86_64: `root=/dev/vda ro` for the root
/// drive, `pci=off` without PCI, and one
/// `virtio_mmio.device=<size>K@0x<address>:<irq>` per virtio device. Measured
/// with v1.18.0 on 2026-12-11 (drydock#414): 200 bytes for 5 devices, 35 a
/// device and 36 from the sixth on. Each device is reserved 40 bytes, the
/// longest measured plus 4 for a longer address or interrupt. Measure again
/// when the Firecracker drydock is tested with changes.
pub fn firecracker_appends(devices: usize) -> usize {
    " root=/dev/vda ro".len() + " pci=off".len() + 40 * devices
}
/// The kernel parameters every drydock guest boots with: Firecracker's
/// defaults without `8250.nr_uarts=0`, so the serial console is the init's
/// and the agent's log, and `reboot=k panic=1`, so that the init's reboot or
/// a kernel panic ends the VMM. The root is the read-only base.
/// `dummy.numdummies=0`: the built-in dummy driver makes no `dummy0` of its
/// own beside the init's `drydock0`.
/// `clocksource=kvm-clock`: the kernel otherwise moves to `tsc` once it finds
/// the TSC stable, and the wall-clock correction Firecracker makes on a
/// snapshot load (`clock_realtime`) reaches kvm-clock only, so a resumed
/// guest would stay behind by the time it was suspended.
const BOOT_PARAMETERS: &str = "console=ttyS0 reboot=k panic=1 nomodule i8042.noaux i8042.nomux i8042.dumbkbd swiotlb=noforce \
     dummy.numdummies=0 clocksource=kvm-clock ro";

/// One directory of the data drive mounted at a guest path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bind {
    /// A single directory name on the data drive, made on first boot.
    pub source: String,
    /// An absolute guest path.
    pub target: String,
}

/// What the init needs for one VM, as the host sets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub hostname: String,
    /// The agent's vsock port.
    pub vsock_port: u32,
    /// The writable drive: the overlay's upper layer.
    pub upper: String,
    /// The data drive, which outlives the VM.
    pub data: String,
    /// Directories of the data drive and where they are mounted, in order.
    pub binds: Vec<Bind>,
    /// The agent's `PATH`: the kernel gives init none.
    pub path: String,
    /// The agent's `RLIMIT_NOFILE`, soft and hard. The kernel starts init
    /// with 1024 and 4096.
    pub nofile: u64,
    /// The capabilities left in the agent's bounding set, as a mask of
    /// capability numbers; the rest are dropped before it runs.
    pub capabilities: u64,
}

/// Why a configuration cannot be put on, or read from, a command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// A value the command line cannot carry or the init cannot use.
    Invalid {
        key: &'static str,
        reason: String,
    },
    /// A parameter the init does not know.
    Unknown(String),
    Missing(&'static str),
    Repeated(&'static str),
    /// The whole command line, with what Firecracker appends, exceeds its limit.
    TooLong {
        length: usize,
        limit: usize,
    },
}
impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { key, reason } => write!(f, "drydock.{key}: {reason}"),
            Self::Unknown(parameter) => write!(f, "unknown init parameter {parameter}"),
            Self::Missing(key) => write!(f, "drydock.{key} is missing"),
            Self::Repeated(key) => write!(f, "drydock.{key} is given twice"),
            Self::TooLong { length, limit } => {
                write!(f, "the kernel command line would be {length} bytes with what Firecracker appends; its limit is {limit}")
            }
        }
    }
}
impl std::error::Error for ConfigError {}

const PREFIX: &str = "drydock.";

/// A value the kernel's parser keeps whole: printable ASCII without spaces or
/// quotes, which it would split on or strip.
fn plain(key: &'static str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic() && b != b'"') {
        return Err(ConfigError::Invalid { key, reason: format!("{value:?} must be printable ASCII without spaces or quotes") });
    }
    Ok(())
}
fn absolute(key: &'static str, value: &str) -> Result<(), ConfigError> {
    plain(key, value)?;
    if !value.starts_with('/') || value.split('/').any(|part| part == "..") {
        return Err(ConfigError::Invalid { key, reason: format!("{value:?} must be an absolute path without ..") });
    }
    Ok(())
}

impl Config {
    /// Whether the init can use every value, and the command line carry it.
    pub fn check(&self) -> Result<(), ConfigError> {
        let hostname = &self.hostname;
        if hostname.is_empty() || hostname.len() > 64 || !hostname.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.') {
            return Err(ConfigError::Invalid { key: "hostname", reason: format!("{hostname:?} must be 1 to 64 letters, digits, - or .") });
        }
        // Port u32::MAX is VMADDR_PORT_ANY, which no listener binds as itself.
        if self.vsock_port == u32::MAX {
            return Err(ConfigError::Invalid { key: "vsock", reason: "port 4294967295 is VMADDR_PORT_ANY".into() });
        }
        absolute("upper", &self.upper)?;
        absolute("data", &self.data)?;
        for bind in &self.binds {
            plain("bind", &bind.source)?;
            if bind.source.contains(['/', ':']) || bind.source == "." || bind.source == ".." {
                return Err(ConfigError::Invalid { key: "bind", reason: format!("{:?} must be one directory name", bind.source) });
            }
            absolute("bind", &bind.target)?;
        }
        plain("path", &self.path)?;
        if self.nofile == 0 {
            return Err(ConfigError::Invalid { key: "nofile", reason: "must be positive".into() });
        }
        Ok(())
    }

    /// The configuration as kernel parameters, one per setting.
    pub fn encode(&self) -> Result<String, ConfigError> {
        self.check()?;
        let mut parameters = vec![
            format!("{PREFIX}hostname={}", self.hostname),
            format!("{PREFIX}vsock={}", self.vsock_port),
            format!("{PREFIX}upper={}", self.upper),
            format!("{PREFIX}data={}", self.data),
        ];
        parameters.extend(self.binds.iter().map(|b| format!("{PREFIX}bind={}:{}", b.source, b.target)));
        parameters.push(format!("{PREFIX}path={}", self.path));
        parameters.push(format!("{PREFIX}nofile={}", self.nofile));
        parameters.push(format!("{PREFIX}caps={:x}", self.capabilities));
        Ok(parameters.join(" "))
    }

    /// The configuration from a whole command line, as `/proc/cmdline` holds
    /// it: other parameters are the kernel's and are passed over.
    pub fn decode(command_line: &str) -> Result<Self, ConfigError> {
        fn set<T>(slot: &mut Option<T>, key: &'static str, value: T) -> Result<(), ConfigError> {
            if slot.replace(value).is_some() {
                return Err(ConfigError::Repeated(key));
            }
            Ok(())
        }
        fn number<T>(key: &'static str, value: &str, radix_16: bool) -> Result<T, ConfigError>
        where
            T: TryFrom<u64>,
        {
            let parsed = if radix_16 { u64::from_str_radix(value, 16).ok() } else { value.parse::<u64>().ok() };
            parsed
                .and_then(|n| T::try_from(n).ok())
                .ok_or_else(|| ConfigError::Invalid { key, reason: format!("{value:?} is not a number in range") })
        }
        let (mut hostname, mut vsock, mut upper, mut data, mut path, mut nofile, mut caps) = (None, None, None, None, None, None, None);
        let mut binds = Vec::new();
        for parameter in command_line.split_ascii_whitespace() {
            let Some(setting) = parameter.strip_prefix(PREFIX) else { continue };
            let (key, value) = setting.split_once('=').ok_or_else(|| ConfigError::Unknown(parameter.to_owned()))?;
            match key {
                "hostname" => set(&mut hostname, "hostname", value.to_owned())?,
                "vsock" => set(&mut vsock, "vsock", number("vsock", value, false)?)?,
                "upper" => set(&mut upper, "upper", value.to_owned())?,
                "data" => set(&mut data, "data", value.to_owned())?,
                "bind" => {
                    let (source, target) = value
                        .split_once(':')
                        .ok_or_else(|| ConfigError::Invalid { key: "bind", reason: format!("{value:?} is not name:path") })?;
                    binds.push(Bind { source: source.to_owned(), target: target.to_owned() });
                }
                "path" => set(&mut path, "path", value.to_owned())?,
                "nofile" => set(&mut nofile, "nofile", number("nofile", value, false)?)?,
                "caps" => set(&mut caps, "caps", number("caps", value, true)?)?,
                _ => return Err(ConfigError::Unknown(parameter.to_owned())),
            }
        }
        let config = Self {
            hostname: hostname.ok_or(ConfigError::Missing("hostname"))?,
            vsock_port: vsock.ok_or(ConfigError::Missing("vsock"))?,
            upper: upper.ok_or(ConfigError::Missing("upper"))?,
            data: data.ok_or(ConfigError::Missing("data"))?,
            binds,
            path: path.ok_or(ConfigError::Missing("path"))?,
            nofile: nofile.ok_or(ConfigError::Missing("nofile"))?,
            capabilities: caps.ok_or(ConfigError::Missing("caps"))?,
        };
        config.check()?;
        Ok(config)
    }

    /// The kernel command line booting this guest with `devices` virtio
    /// devices, refused when it and what Firecracker appends would exceed
    /// Firecracker's limit.
    pub fn command_line(&self, devices: usize) -> Result<String, ConfigError> {
        let line = format!("{BOOT_PARAMETERS} init={INIT_PATH} {}", self.encode()?);
        let length = line.len() + firecracker_appends(devices);
        if length > COMMAND_LINE_LIMIT {
            return Err(ConfigError::TooLong { length, limit: COMMAND_LINE_LIMIT });
        }
        Ok(line)
    }
}

/// The guest kernel's configuration: what drydock requires of it, and what
/// a given `.config` says of itself.
/// The links a /dev has beside its device nodes, which devtmpfs does not
/// make: `fd` and the three standard streams, into `/proc/self/fd`.
pub const STANDARD_LINKS: [(&str, &str); 4] =
    [("fd", "/proc/self/fd"), ("stdin", "/proc/self/fd/0"), ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2")];

/// Makes [`STANDARD_LINKS`] in `dev`, leaving any entry already at one of
/// their names as it is.
#[cfg(unix)]
pub fn link_standard_streams(dev: &std::path::Path) -> std::io::Result<()> {
    for (name, target) in STANDARD_LINKS {
        match std::os::unix::fs::symlink(target, dev.join(name)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            other => other?,
        }
    }
    Ok(())
}

pub mod kernel {
    /// The fragment drydock's guest kernel is built with, over Firecracker's
    /// own guest configuration (see `kernel/README.md`).
    pub const FRAGMENT: &str = include_str!("../kernel/drydock.config");

    /// The options the fragment requires built in (`CONFIG_X=y`).
    pub fn required() -> impl Iterator<Item = &'static str> {
        FRAGMENT.lines().filter_map(|line| line.trim().strip_suffix("=y")).filter(|option| option.starts_with("CONFIG_"))
    }

    /// The required options a kernel's `.config` does not build in, in the
    /// fragment's order. A module (`=m`) does not count: the guest boots
    /// with `nomodule` and carries no modules.
    pub fn missing(config: &str) -> Vec<&'static str> {
        let built_in: std::collections::BTreeSet<&str> =
            config.lines().filter_map(|line| line.trim().strip_suffix("=y")).filter(|o| o.starts_with("CONFIG_")).collect();
        required().filter(|option| !built_in.contains(option)).collect()
    }

    /// The release a `.config` names in its header, as `make` writes it:
    /// `# Linux/x86 6.18.65 Kernel Configuration`.
    pub fn release(config: &str) -> Option<&str> {
        config.lines().take(8).find_map(|line| {
            let rest = line.strip_prefix("# Linux/")?.strip_suffix(" Kernel Configuration")?;
            rest.split_once(' ').map(|(_, release)| release)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;

    // Draws a value from characters that include the separators the encoding
    // relies on (`:`, `/`, `.`, `=`) and the ones it must refuse (space and
    // quote), empty values included.
    fn text(tc: &hegel::TestCase, alphabet: &str, max: usize) -> String {
        let chars: Vec<char> = alphabet.chars().collect();
        let len = tc.draw(gs::integers::<usize>().min_value(0).max_value(max));
        (0..len).map(|_| chars[tc.draw(gs::integers::<usize>().min_value(0).max_value(chars.len() - 1))]).collect()
    }

    // The init reads back exactly what the host encoded, among the kernel's own
    // parameters, for every configuration `check` accepts; one `check`
    // refuses is refused by `encode` and never reaches a command line.
    #[hegel::test]
    fn configurations_round_trip_through_the_command_line(tc: hegel::TestCase) {
        let alphabet = "ab9-./:= \"";
        let binds = (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(3)))
            .map(|_| Bind { source: text(&tc, alphabet, 6), target: format!("/{}", text(&tc, alphabet, 6)) })
            .collect();
        let config = Config {
            hostname: text(&tc, alphabet, 70),
            vsock_port: tc.draw(gs::sampled_from(vec![0, 1, 1024, u32::MAX - 1, u32::MAX])),
            upper: format!("/{}", text(&tc, alphabet, 8)),
            data: tc.draw(gs::sampled_from(vec!["/dev/vdc".to_owned(), "dev/vdc".to_owned(), "/dev/../vdc".to_owned()])),
            binds,
            path: text(&tc, alphabet, 20),
            nofile: tc.draw(gs::sampled_from(vec![0, 1, 1 << 20, u64::MAX])),
            capabilities: tc.draw(gs::sampled_from(vec![0, 1, (1 << 41) - 1, u64::MAX])),
        };
        match config.encode() {
            Ok(encoded) => {
                assert!(config.check().is_ok());
                let line = format!("console=ttyS0 root=/dev/vda ro {encoded} pci=off virtio_mmio.device=4K@0xc0001000:5");
                assert_eq!(Config::decode(&line), Ok(config));
            }
            Err(error) => assert_eq!(config.check(), Err(error)),
        }
    }

    // The command line is refused exactly when it and what Firecracker appends
    // exceed 2048 bytes; an accepted one carries the configuration whole. The
    // configuration is built to a drawn length: one byte either side of the
    // limit, the limit itself, or well clear of it.
    #[hegel::test]
    fn command_lines_are_held_to_firecrackers_limit(tc: hegel::TestCase) {
        let devices = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let target = COMMAND_LINE_LIMIT.checked_add_signed(tc.draw(gs::sampled_from(vec![-300, -1, 0, 1, 300]))).unwrap();
        let config = |binds: usize, hostname: usize| Config {
            hostname: "h".repeat(hostname),
            vsock_port: 1024,
            upper: "/dev/vdb".into(),
            data: "/dev/vdc".into(),
            binds: (0..binds).map(|n| Bind { source: format!("d{n}"), target: format!("/mnt/d{n}") }).collect(),
            path: "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
            nofile: 1 << 20,
            capabilities: u64::MAX >> 23,
        };
        let length = |config: &Config| {
            format!("{BOOT_PARAMETERS} init={INIT_PATH} {}", config.encode().unwrap()).len() + firecracker_appends(devices)
        };
        // Binds fill to within one bind of the target; the hostname, up to
        // 64 bytes, makes up the rest.
        let mut binds = 0;
        while length(&config(binds + 1, 1)) <= target {
            binds += 1;
        }
        let config = config(binds, target - length(&config(binds, 1)) + 1);
        let length = length(&config);
        assert_eq!(length, target);
        match config.command_line(devices) {
            Ok(line) => {
                assert!(length <= COMMAND_LINE_LIMIT);
                assert!(line.contains(&format!("init={INIT_PATH}")));
                assert_eq!(Config::decode(&line), Ok(config));
            }
            Err(error) => {
                assert!(length > COMMAND_LINE_LIMIT);
                assert_eq!(error, ConfigError::TooLong { length, limit: COMMAND_LINE_LIMIT });
            }
        }
    }

    fn example() -> Config {
        Config {
            hostname: "vm".into(),
            vsock_port: 1024,
            upper: "/dev/vdb".into(),
            data: "/dev/vdc".into(),
            binds: vec![Bind { source: "home".into(), target: "/home".into() }],
            path: "/usr/bin:/bin".into(),
            nofile: 1 << 20,
            capabilities: u64::MAX >> 23,
        }
    }

    // The guest keeps kvm-clock as its clocksource, the one Firecracker's
    // `clock_realtime` moves on a snapshot load, and the init still reads its
    // configuration from the line that says so.
    #[test]
    fn guests_boot_on_kvm_clock() {
        let line = example().command_line(5).unwrap();
        assert!(line.split_ascii_whitespace().any(|parameter| parameter == "clocksource=kvm-clock"), "{line}");
        assert_eq!(Config::decode(&line), Ok(example()));
    }

    // What Firecracker v1.18.0 appended on feta (drydock#414): 25 bytes, 35 a
    // device for the first five and 36 from the sixth on. The reserve covers
    // it with room to spare for any VM, which has at least its root drive.
    #[test]
    fn the_reserve_covers_what_firecracker_was_measured_to_append() {
        for devices in 1..=8usize {
            let measured = 25 + 35 * devices.min(5) + 36 * devices.saturating_sub(5);
            assert!(
                firecracker_appends(devices) > measured,
                "{devices} devices: {} reserved, {measured} measured",
                firecracker_appends(devices)
            );
        }
    }

    // A /dev gets each standard link once: missing ones are made pointing
    // into /proc/self/fd, and an entry already at a name is left as it was,
    // so the init can run it over a /dev that has some of them.
    #[hegel::test]
    fn standard_links_are_made_and_existing_entries_kept(tc: hegel::TestCase) {
        let dev = tempfile::tempdir().unwrap();
        let mut kept = Vec::new();
        for (name, _) in STANDARD_LINKS {
            if tc.draw(gs::booleans()) {
                std::fs::write(dev.path().join(name), name).unwrap();
                kept.push(name);
            }
        }
        link_standard_streams(dev.path()).unwrap();
        link_standard_streams(dev.path()).unwrap();
        for (name, target) in STANDARD_LINKS {
            let path = dev.path().join(name);
            if kept.contains(&name) {
                // Look at the entry itself: following a link to fd 0 would read stdin.
                assert!(std::fs::symlink_metadata(&path).unwrap().is_file(), "{name} was replaced");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), name, "{name} was replaced");
            } else {
                assert_eq!(std::fs::read_link(&path).unwrap(), std::path::Path::new(target));
            }
        }
    }

    // A kernel lacks exactly the required options its .config does not build
    // in: one left unset or built as a module is missing, and options beyond
    // the fragment change nothing.
    #[hegel::test]
    fn a_kernel_config_lacks_what_it_does_not_build_in(tc: hegel::TestCase) {
        let required: Vec<&str> = kernel::required().collect();
        let mut expected = Vec::new();
        let mut config = String::from("#\n# Linux/x86 6.18.65 Kernel Configuration\n#\nCONFIG_EXTRA=y\n");
        for option in &required {
            match tc.draw(gs::integers::<u8>().min_value(0).max_value(3)) {
                0 => config.push_str(&format!("{option}=y\n")),
                1 => {
                    config.push_str(&format!("{option}=m\n"));
                    expected.push(*option);
                }
                2 => {
                    config.push_str(&format!("# {option} is not set\n"));
                    expected.push(*option);
                }
                _ => expected.push(*option),
            }
        }
        assert_eq!(kernel::missing(&config), expected);
        assert_eq!(kernel::release(&config), Some("6.18.65"));
    }
}
