#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use thiserror::Error;

use crate::macos_helper;

pub const INFO_PLIST: &str = "apps/macos/bundle/Info.plist";
pub const ICON: &str = "apps/macos/bundle/Resources/icon.png";
/// Bundled LaunchAgent plist registered via SMAppService.agent so portholed
/// runs as its own launchd job and can vend the attach MachService.
pub const LAUNCH_AGENT_PLIST: &str = "apps/macos/bundle/LaunchAgents/work.flotilla.porthole.daemon.plist";
pub const LAUNCH_AGENT_PLIST_NAME: &str = "work.flotilla.porthole.daemon.plist";

#[derive(Debug)]
pub struct BundleOptions {
    pub release: bool,
    pub refresh: bool,
    pub sign: Option<String>,
    pub unsigned: bool,
}

#[derive(Debug, Error)]
pub enum BundleError {
    #[error("{0}")]
    InvalidSigningIdentity(String),
    #[error(
        "Apple Development signing identity required for Porthole dev bundles.\n\n\
         Ad-hoc signing is a hard failure because macOS TCC grants are keyed to the\n\
         bundle's designated requirement. For ad-hoc signatures that requirement is\n\
         cdhash-based and changes on every rebuild, so Accessibility and Screen\n\
         Recording grants silently stop matching the installed app.\n\n\
         Install or import an Apple Development certificate, then rerun this command:\n\
           Xcode -> Settings -> Accounts -> Manage Certificates -> + -> Apple Development\n\
           security import <file>.p12 -k ~/Library/Keychains/login.keychain-db"
    )]
    MissingSigningIdentity,
    #[error("failed to run `{command}`: {source}")]
    CommandIo { command: String, source: io::Error },
    #[error("`{command}` failed with status {status}")]
    CommandFailed { command: String, status: String },
    #[error("failed to parse Cargo metadata: {0}")]
    CargoMetadata(serde_json::Error),
    #[error("{context}: {source}")]
    Io { context: String, source: io::Error },
}

#[derive(serde::Deserialize)]
struct Metadata {
    target_directory: PathBuf,
    packages: Vec<MetadataPackage>,
}

#[derive(serde::Deserialize)]
pub struct MetadataPackage {
    pub name: String,
    pub manifest_path: PathBuf,
}

fn cargo_metadata() -> Result<Metadata, BundleError> {
    let args = ["metadata", "--format-version", "1", "--no-deps"];
    let command = format_command("cargo", &args);
    let output = Command::new("cargo").args(args).output().map_err(|source| BundleError::CommandIo {
        command: command.clone(),
        source,
    })?;
    if !output.status.success() {
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        return Err(BundleError::CommandFailed {
            command,
            status: output.status.to_string(),
        });
    }
    serde_json::from_slice(&output.stdout).map_err(BundleError::CargoMetadata)
}

/// Porthole's own packages: the workspace members whose manifests lie beneath
/// `root`, Porthole's directory. In Porthole's repository that is the whole
/// workspace; in the monorepo tree, whose one workspace holds every project, it
/// is Porthole's part of it, so the bundle never builds the other projects.
pub fn own_packages(packages: &[MetadataPackage], root: &Path) -> Vec<String> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut names: Vec<String> = packages
        .iter()
        .filter(|package| {
            package
                .manifest_path
                .canonicalize()
                .unwrap_or_else(|_| package.manifest_path.clone())
                .starts_with(&root)
        })
        .map(|package| package.name.clone())
        .collect();
    names.sort();
    names
}

pub fn profile_name(release: bool) -> &'static str {
    if release { "release" } else { "debug" }
}

/// `cargo build` of Porthole's packages (`own_packages`), named one by one
/// rather than `--workspace`, which in the monorepo tree is every project.
pub fn build_command_args(release: bool, packages: &[String]) -> Vec<String> {
    let mut args = vec!["build".to_owned()];
    for package in packages {
        args.extend(["-p".to_owned(), package.clone()]);
    }
    args.push("--locked".to_owned());
    if release {
        args.push("--release".to_owned());
    }
    args
}

pub fn parse_apple_development_identity(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let start = line.find('"')?;
        let end = line.rfind('"')?;
        if end <= start {
            return None;
        }
        let identity = &line[start + 1..end];
        identity.starts_with("Apple Development:").then(|| identity.to_owned())
    })
}

pub fn validate_sign_identity(sign: Option<&str>) -> Result<Option<String>, BundleError> {
    match sign {
        Some(identity) if identity.trim().is_empty() || identity == "-" => Err(BundleError::InvalidSigningIdentity(
            "--sign requires an Apple Development signing identity; ad-hoc signing is not supported for Porthole dev bundles".to_owned(),
        )),
        Some(identity) => Ok(Some(identity.to_owned())),
        None => Ok(None),
    }
}

/// The bridge is a required workspace binary. Portholed finds it as a sibling
/// in the signed bundle; JACKSTAY_BRIDGE_BIN is a development override.
fn bridge_binary_from(env: Option<std::ffi::OsString>, profile_dir: &Path) -> PathBuf {
    if let Some(path) = env.filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    profile_dir.join("jackstay-bridge")
}

pub fn run(options: BundleOptions) -> Result<(), BundleError> {
    let profile = profile_name(options.release);
    let identity = if options.unsigned {
        if options.sign.is_some() {
            return Err(BundleError::InvalidSigningIdentity(
                "--unsigned cannot be combined with --sign".to_owned(),
            ));
        }
        None
    } else {
        Some(choose_sign_identity(options.sign.as_deref())?)
    };

    let metadata = cargo_metadata()?;
    let target_dir = metadata.target_directory;
    let profile_dir = target_dir.join(profile);
    if !options.refresh {
        let porthole = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let packages = own_packages(&metadata.packages, &porthole);
        if packages.is_empty() {
            return Err(BundleError::Io {
                context: format!("no workspace package lies beneath {}", porthole.display()),
                source: io::Error::new(io::ErrorKind::NotFound, "Porthole's packages not found"),
            });
        }
        run_status_owned("cargo", &build_command_args(options.release, &packages))?;
        run_status_owned("swift", &macos_helper::swift_build_args(&target_dir, options.release))?;
    }

    let daemon_bin = profile_dir.join("portholed");
    let cli_bin = profile_dir.join("porthole");
    let helper_bin = macos_helper::built_helper_path(&target_dir, options.release);
    let bridge_bin = bridge_binary_from(std::env::var_os("JACKSTAY_BRIDGE_BIN"), &profile_dir);
    ensure_file(&daemon_bin)?;
    ensure_file(&cli_bin)?;
    ensure_file(&helper_bin)?;
    ensure_file(&bridge_bin)?;

    let app = profile_dir.join("Porthole.app");
    if app.exists() {
        fs::remove_dir_all(&app).map_err(|source| BundleError::Io {
            context: format!("failed to remove {}", app.display()),
            source,
        })?;
    }

    let contents = app.join("Contents");
    let macos_dir = contents.join("MacOS");
    let resources_dir = contents.join("Resources");
    let launch_agents_dir = contents.join("Library").join("LaunchAgents");
    create_dir_all(&macos_dir)?;
    create_dir_all(&resources_dir)?;
    create_dir_all(&launch_agents_dir)?;

    copy_file(Path::new(INFO_PLIST), &contents.join("Info.plist"))?;
    copy_file(Path::new(ICON), &resources_dir.join("icon.png"))?;
    // Copy before codesign so the LaunchAgent plist is sealed into the app's
    // signature (SMAppService validates the bundled plist against it).
    copy_file(Path::new(LAUNCH_AGENT_PLIST), &launch_agents_dir.join(LAUNCH_AGENT_PLIST_NAME))?;
    copy_executable(&helper_bin, &macos_dir.join("PortholeHelper"))?;
    copy_executable(&daemon_bin, &macos_dir.join("portholed"))?;
    copy_executable(&cli_bin, &macos_dir.join("porthole"))?;
    copy_executable(&bridge_bin, &macos_dir.join("jackstay-bridge"))?;

    if let Some(identity) = &identity {
        for name in ["PortholeHelper", "portholed", "porthole", "jackstay-bridge"] {
            let binary = macos_dir.join(name);
            if binary.is_file() {
                run_status("codesign", &["-s", identity, "--force", &binary.to_string_lossy()])?;
            }
        }
        run_status("codesign", &["-s", identity, "--force", &app.to_string_lossy()])?;
        run_status("codesign", &["--verify", "--deep", "--strict", &app.to_string_lossy()])?;
    }

    println!("bundle mode: helper app");
    println!("bundle built: {}", app.display());
    println!("signed with:      {}", identity.as_deref().unwrap_or("none (candidate only)"));
    println!("bridge:           {} (bundled as jackstay-bridge)", bridge_bin.display());
    if identity.is_none() {
        println!("Central signing and promotion are required before installation.");
        return Ok(());
    }
    println!(
        "install/restart:   \"{}\" install --user --force",
        macos_dir.join("porthole").display()
    );
    println!("grant permissions: porthole onboard");
    println!();
    println!("Do not launch portholed directly from a terminal for onboarding; macOS may");
    println!("attribute TCC prompts to the terminal app instead of Porthole.");

    Ok(())
}

fn choose_sign_identity(sign: Option<&str>) -> Result<String, BundleError> {
    if let Some(identity) = validate_sign_identity(sign)? {
        return Ok(identity);
    }

    let output = Command::new("security")
        .args(["find-identity", "-v", "-p", "codesigning"])
        .output()
        .map_err(|source| BundleError::CommandIo {
            command: "security find-identity -v -p codesigning".to_owned(),
            source,
        })?;

    parse_apple_development_identity(&String::from_utf8_lossy(&output.stdout)).ok_or(BundleError::MissingSigningIdentity)
}

fn ensure_file(path: &Path) -> Result<(), BundleError> {
    path.is_file().then_some(()).ok_or_else(|| BundleError::Io {
        context: format!("missing binary: {}", path.display()),
        source: io::Error::new(io::ErrorKind::NotFound, "file not found"),
    })
}

fn create_dir_all(path: &Path) -> Result<(), BundleError> {
    fs::create_dir_all(path).map_err(|source| BundleError::Io {
        context: format!("failed to create {}", path.display()),
        source,
    })
}

fn copy_file(from: &Path, to: &Path) -> Result<(), BundleError> {
    fs::copy(from, to).map(|_| ()).map_err(|source| BundleError::Io {
        context: format!("failed to copy {} to {}", from.display(), to.display()),
        source,
    })
}

fn copy_executable(from: &Path, to: &Path) -> Result<(), BundleError> {
    copy_file(from, to)?;
    let permissions = fs::metadata(to)
        .map_err(|source| BundleError::Io {
            context: format!("failed to read permissions for {}", to.display()),
            source,
        })?
        .permissions();
    #[cfg(unix)]
    let mut permissions = permissions;
    #[cfg(unix)]
    permissions.set_mode(0o755);
    fs::set_permissions(to, permissions).map_err(|source| BundleError::Io {
        context: format!("failed to make {} executable", to.display()),
        source,
    })
}

fn run_status(command: &str, args: &[&str]) -> Result<(), BundleError> {
    let status = Command::new(command).args(args).status().map_err(|source| BundleError::CommandIo {
        command: format_command(command, args),
        source,
    })?;

    if status.success() {
        Ok(())
    } else {
        Err(BundleError::CommandFailed {
            command: format_command(command, args),
            status: status.to_string(),
        })
    }
}

fn run_status_owned(command: &str, args: &[String]) -> Result<(), BundleError> {
    let status = Command::new(command).args(args).status().map_err(|source| BundleError::CommandIo {
        command: format_command_owned(command, args),
        source,
    })?;

    if status.success() {
        Ok(())
    } else {
        Err(BundleError::CommandFailed {
            command: format_command_owned(command, args),
            status: status.to_string(),
        })
    }
}

fn format_command(command: &str, args: &[&str]) -> String {
    std::iter::once(command).chain(args.iter().copied()).collect::<Vec<_>>().join(" ")
}

fn format_command_owned(command: &str, args: &[String]) -> String {
    std::iter::once(command.to_owned())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_binary_prefers_the_environment_and_ignores_an_empty_value() {
        let profile_dir = Path::new("build-output").join("debug");
        assert_eq!(
            bridge_binary_from(Some("/opt/jackstay-bridge".into()), &profile_dir),
            PathBuf::from("/opt/jackstay-bridge")
        );
        // Missing builds must still resolve to a required path, not silently
        // turn into a bundle without a bridge.
        let missing = profile_dir.join("jackstay-bridge");
        assert_eq!(bridge_binary_from(Some("".into()), &profile_dir), missing);
        assert_eq!(bridge_binary_from(None, &profile_dir), missing);
    }

    /// Drift guard: the bundled daemon plist declares the attach MachService by
    /// literal string (a static plist can't reference a Rust constant), but
    /// portholed only answers on `MACOS_NATIVE_ATTACH_MACH_SERVICE`. If the two
    /// ever diverge the attach server silently won't be found, so pin them here.
    #[test]
    fn bundled_plist_declares_the_attach_mach_service() {
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let plist = std::fs::read_to_string(workspace_root.join(super::LAUNCH_AGENT_PLIST))
            .expect("bundled daemon plist should be readable from the workspace root");
        let service = porthole_protocol::capture_sessions::MACOS_NATIVE_ATTACH_MACH_SERVICE;
        assert!(
            plist.contains(&format!("<key>{service}</key>")),
            "bundled daemon plist must declare the MachServices key {service:?} (got:\n{plist})"
        );

        // The Label must match the plist file name (sans .plist), which is the
        // launchd job id onboard's `kickstart`/`is_loaded` target. A mismatch
        // would silently misdirect restarts to a non-existent job.
        let label = super::LAUNCH_AGENT_PLIST_NAME
            .strip_suffix(".plist")
            .expect("plist name ends in .plist");
        assert!(
            plist.contains(&format!("<string>{label}</string>")),
            "bundled daemon plist Label must be {label:?} (got:\n{plist})"
        );
    }
}
