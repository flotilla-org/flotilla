//! An OCI image as one read-only ext4 base: its layers and the tools image's
//! pulled by digest, applied in order into one tar, and that tar made into a
//! filesystem by `mke2fs -d`, which keeps every entry's owner and mode without
//! root on the host.
use crate::module::{Result, refused};
use drydock_oci::{Descriptor, ImageRef, Registry};
use drydock_protocol::*;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

/// The size of one ranged blob read.
const CHUNK: u64 = 64 << 20;
const BLOCK: u64 = 4096;
/// The oldest mke2fs whose `-d` takes a tarball.
pub const MKE2FS_TARBALL: (u32, u32, u32) = (1, 47, 1);
/// Directories every base has, whether the image does or not: where the kernel
/// and the init mount their filesystems.
const KERNEL_DIRECTORIES: [&str; 5] = ["/dev", "/proc", "/sys", "/run", "/tmp"];

const GZIP_LAYERS: [&str; 2] = ["application/vnd.oci.image.layer.v1.tar+gzip", "application/vnd.docker.image.rootfs.diff.tar.gzip"];
const PLAIN_LAYER: &str = "application/vnd.oci.image.layer.v1.tar";

fn internal(reason: impl Into<String>, error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::Internal { reason: reason.into(), provider_error: error.to_string() }
}

/// One image's layers, pulled into `work` as plain tars, bottom first,
/// together unpacking to no more than `budget` bytes, which they spend.
#[allow(clippy::too_many_arguments)]
pub async fn pull(
    http: Arc<dyn rigging_http_client::HttpClient>,
    reference: &str,
    credential: Option<RegistryCredential>,
    platform: &Platform,
    work: &Path,
    name: &str,
    budget: &mut u64,
) -> Result<Vec<PathBuf>> {
    let image = ImageRef::parse(reference)?;
    let registry = Registry::new(http, &image.registry, credential, None)?;
    let manifest = registry.platform_manifest(&image, platform).await?;
    let config: serde_json::Value = serde_json::from_slice(&registry.config(&image.repository, &manifest).await?)
        .map_err(|e| internal(format!("the config of {reference} is not JSON"), e))?;
    if config["os"].as_str() != Some(&platform.os) || config["architecture"].as_str() != Some(&platform.architecture) {
        return Err(ProtocolError::ImageRefused {
            reason: format!("{reference} is not built for {platform}"),
            refusal: ImageRefusal::UnsupportedPlatform { platform: platform.clone() },
        });
    }
    let mut layers = Vec::new();
    for (n, layer) in manifest.layers()?.into_iter().enumerate() {
        let tar = work.join(format!("{name}-{n}.tar"));
        *budget -= pull_layer(&registry, &image.repository, &layer, &tar, *budget).await?;
        layers.push(tar);
    }
    Ok(layers)
}

/// A layer, verified against its digest, then unpacked to a plain tar of at
/// most `budget` bytes: a small gzip can claim any size. Its size unpacked.
async fn pull_layer(registry: &Registry, repository: &str, layer: &Descriptor, tar: &Path, budget: u64) -> Result<u64> {
    let gzip = GZIP_LAYERS.contains(&layer.media_type.as_str());
    if !gzip && layer.media_type != PLAIN_LAYER {
        return Err(refused(format!("drydock reads gzip and plain tar layers, not {}", layer.media_type)));
    }
    let pulled = tar.with_extension("pulled");
    let mut file = BufWriter::new(File::create(&pulled).map_err(|e| internal("cannot store a layer", e))?);
    registry.pull_blob(repository, layer, CHUNK, &mut |bytes| file.write_all(bytes)).await?;
    file.flush().map_err(|e| internal("cannot store a layer", e))?;
    drop(file);
    let (pulled_path, tar) = (pulled.clone(), tar.to_path_buf());
    let unpacked = tokio::task::spawn_blocking(move || -> io::Result<u64> {
        if gzip {
            let input = flate2::read::GzDecoder::new(BufReader::new(File::open(&pulled_path)?));
            let written = io::copy(&mut input.take(budget.saturating_add(1)), &mut BufWriter::new(File::create(&tar)?))?;
            std::fs::remove_file(&pulled_path)?;
            Ok(written)
        } else {
            let size = std::fs::metadata(&pulled_path)?.len();
            std::fs::rename(&pulled_path, &tar)?;
            Ok(size)
        }
    })
    .await
    .map_err(|e| internal("unpacking a layer stopped", e))?
    .map_err(|e| internal(format!("cannot unpack layer {}", layer.digest), e))?;
    if unpacked > budget {
        return Err(refused(format!("layer {} unpacks past what is left of the instance's unpacked_bytes ({budget} bytes)", layer.digest)));
    }
    Ok(unpacked)
}

/// What a flattened image holds.
#[derive(Debug, Default)]
pub struct Flattened {
    /// Every path that is not a directory.
    pub files: BTreeSet<String>,
    /// Entries in the tar, directories included.
    pub entries: u64,
    /// The 4 KiB blocks its regular files fill.
    pub blocks: u64,
}

/// One entry of one layer.
struct Entry {
    layer: usize,
    /// Its place in its layer.
    index: usize,
    path: String,
    header: tar::Header,
    /// Where its data starts in the layer's tar.
    data: u64,
    link: Option<String>,
    /// Extended attributes, as PAX records.
    xattrs: Vec<(String, Vec<u8>)>,
}
impl Entry {
    fn is_dir(&self) -> bool {
        self.header.entry_type().is_dir()
    }
    fn is_hard_link(&self) -> bool {
        self.header.entry_type().is_hard_link()
    }
}

/// `path` without a leading `./` or `/` or a trailing `/`; refused when it
/// leaves the root.
fn normal(path: &[u8]) -> std::result::Result<String, String> {
    let text = std::str::from_utf8(path).map_err(|_| format!("layer path {} is not UTF-8", String::from_utf8_lossy(path)))?;
    let trimmed = text.trim_start_matches("./").trim_start_matches('/').trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.contains(&"..") {
        return Err(format!("layer path {text} leaves the root"));
    }
    Ok(parts.join("/"))
}
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(at, _)| &path[..at])
}
fn parent_and_name(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}
fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_owned() } else { format!("{parent}/{name}") }
}

fn read_layer(layer: usize, tar: &Path) -> std::result::Result<Vec<Entry>, String> {
    let failed = |e: io::Error| format!("layer {layer} is not a readable tar: {e}");
    let mut archive = tar::Archive::new(File::open(tar).map_err(failed)?);
    let mut entries = Vec::new();
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() || kind.is_pax_local_extensions() || kind.is_gnu_longname() || kind.is_gnu_longlink() {
            continue;
        }
        if kind.is_gnu_sparse() {
            return Err(format!("layer {layer} holds a sparse file, which drydock does not flatten"));
        }
        let path = normal(&entry.path_bytes())?;
        if path.is_empty() {
            continue;
        }
        let link = match entry.link_name_bytes() {
            Some(target) if kind.is_hard_link() => Some(normal(&target)?),
            Some(target) => Some(String::from_utf8(target.into_owned()).map_err(|_| format!("link target of {path} is not UTF-8"))?),
            None => None,
        };
        let mut xattrs = Vec::new();
        if let Some(extensions) = entry.pax_extensions().map_err(failed)? {
            for extension in extensions {
                let extension = extension.map_err(failed)?;
                if let Ok(key) = extension.key()
                    && key.starts_with("SCHILY.xattr.")
                {
                    xattrs.push((key.to_owned(), extension.value_bytes().to_vec()));
                }
            }
        }
        entries.push(Entry {
            layer,
            index: entries.len(),
            path,
            header: entry.header().clone(),
            data: entry.raw_file_position(),
            link,
            xattrs,
        });
    }
    Ok(entries)
}

/// The image's layers (plain tars, bottom first) applied in order, as one
/// tar of the filesystem they make, written to `out`. A whiteout
/// (`.wh.<name>`) removes `<name>` and what is under it from the layers
/// below; an opaque marker (`.wh..wh..opq`) hides what the layers below hold
/// in its directory. Within a layer the last entry for a path wins. Every
/// directory comes before what it holds, a missing parent and every one of
/// `directories` (absolute paths) being made (root's, 0755), and hard links
/// come last, after their targets; a hard link whose target was replaced or
/// removed after it, or came after it, is refused. Owners, modes, times and extended
/// attributes are kept.
pub fn flatten(layers: &[PathBuf], directories: &[&str], out: impl Write) -> std::result::Result<Flattened, String> {
    // Top layer first: a path is decided by the highest layer that holds it.
    let mut decided: HashMap<String, bool> = HashMap::new();
    let mut under_decided: HashSet<String> = HashSet::new();
    // Every non-directory entry met so far, winning or not: each removed
    // what the entries before it had put under it.
    let mut replaced: HashSet<String> = HashSet::new();
    // Directories whiteouts and opaque markers stand in.
    let mut implied: BTreeSet<String> = BTreeSet::new();
    let (mut gone, mut opaque): (HashSet<String>, HashSet<String>) = (HashSet::new(), HashSet::new());
    let mut kept: Vec<Entry> = Vec::new();
    for (n, layer) in layers.iter().enumerate().rev() {
        let (mut layer_gone, mut layer_opaque, mut markers, mut here) = (Vec::new(), Vec::new(), Vec::new(), HashSet::new());
        for entry in read_layer(n, layer)?.into_iter().rev() {
            let (parent, name) = parent_and_name(&entry.path);
            if name == ".wh..wh..opq" {
                layer_opaque.push(parent.to_owned());
                markers.push(parent.to_owned());
                continue;
            }
            if let Some(hidden) = name.strip_prefix(".wh.") {
                layer_gone.push(join(parent, hidden));
                markers.push(parent.to_owned());
                continue;
            }
            let first = here.insert(entry.path.clone());
            let path = entry.path.as_str();
            let hidden = !first
                || decided.contains_key(path)
                || replaced.contains(path)
                || gone.contains(path)
                || ancestors(path).any(|a| gone.contains(a) || opaque.contains(a) || replaced.contains(a))
                // A later entry holds something under it, so it is a directory there.
                || (!entry.is_dir() && under_decided.contains(path));
            if !entry.is_dir() {
                replaced.insert(entry.path.clone());
            }
            if hidden {
                continue;
            }
            decided.insert(entry.path.clone(), entry.is_dir());
            under_decided.extend(ancestors(path).map(str::to_owned));
            kept.push(entry);
        }
        // A marker's directory is in its layer, made before the layer's
        // entries go in: it stands unless something above replaced it.
        for directory in markers.into_iter().filter(|d| !d.is_empty()) {
            let path = directory.as_str();
            let hidden = decided.get(path) == Some(&false)
                || replaced.contains(path)
                || gone.contains(path)
                || ancestors(path).any(|a| gone.contains(a) || opaque.contains(a) || replaced.contains(a));
            if !hidden {
                under_decided.extend(ancestors(path).chain([path]).map(str::to_owned));
                implied.extend(ancestors(path).chain([path]).map(str::to_owned));
            }
        }
        gone.extend(layer_gone);
        opaque.extend(layer_opaque);
    }
    let made = |path: &str| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_mode(0o755);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_size(0);
        Entry { layer: usize::MAX, index: 0, path: path.to_owned(), header, data: 0, link: None, xattrs: vec![] }
    };
    for directory in directories {
        let path = directory.trim_start_matches('/');
        match decided.get(path) {
            Some(true) => {}
            Some(false) => return Err(format!("the image holds /{path}, which drydock needs as a directory")),
            None => {
                decided.insert(path.to_owned(), true);
                kept.push(made(path));
            }
        }
    }
    let missing: BTreeSet<String> = kept
        .iter()
        .flat_map(|e| ancestors(&e.path).map(str::to_owned).collect::<Vec<_>>())
        .chain(implied)
        .filter(|a| !decided.contains_key(a))
        .collect();
    kept.extend(missing.iter().map(|path| made(path)));
    // Parents first: by path components, so `a/b` follows `a` and precedes `a-b`.
    // Hard links last, in the order they were unpacked, so a link to a link
    // follows it.
    let order = |e: &Entry| match e.is_hard_link() {
        false => (false, e.path.split('/').map(str::to_owned).collect::<Vec<_>>(), 0, 0),
        true => (true, vec![], e.layer, e.index),
    };
    kept.sort_by_cached_key(order);
    // A hard link holds what its target was when it was unpacked: the target
    // kept must be what came before the link.
    let place: BTreeMap<&str, (usize, usize, bool)> = kept.iter().map(|e| (e.path.as_str(), (e.layer, e.index, e.is_dir()))).collect();
    for link in kept.iter().filter(|e| e.is_hard_link()) {
        let target = link.link.as_deref().unwrap_or_default();
        match place.get(target) {
            Some((layer, index, false)) if (*layer, *index) < (link.layer, link.index) => {}
            _ => return Err(format!("hard link /{} names /{target}, which the flattened image does not hold as it was", link.path)),
        }
    }
    write(layers, &kept, out)
}

/// The length of a tar header's name and link fields; a name or link that
/// does not fit with a NUL after it goes before the entry in a GNU long-name
/// or long-link record, as GNU tar writes it.
const NAME_FIELD: usize = 100;

/// Appends `header` naming `name` and linking to `link` (empty for none),
/// with `data`. The names go into the archive as the bytes they are: the tar
/// crate's path setters rewrite `\` to `/` on Windows.
fn append_named(
    builder: &mut tar::Builder<impl Write>,
    header: &mut tar::Header,
    name: &[u8],
    link: &[u8],
    data: impl Read,
) -> io::Result<()> {
    fn long(builder: &mut tar::Builder<impl Write>, kind: u8, bytes: &[u8]) -> io::Result<()> {
        let mut header = tar::Header::new_gnu();
        fill(&mut header.as_old_mut().name, b"././@LongLink");
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_size(bytes.len() as u64 + 1);
        header.set_entry_type(tar::EntryType::new(kind));
        header.set_cksum();
        builder.append(&header, bytes.chain(&[0u8][..]))
    }
    fn fill(field: &mut [u8], bytes: &[u8]) {
        field.fill(0);
        let length = bytes.len().min(field.len());
        field[..length].copy_from_slice(&bytes[..length]);
    }
    if name.len() >= NAME_FIELD {
        long(builder, b'L', name)?;
    }
    if link.len() >= NAME_FIELD {
        long(builder, b'K', link)?;
    }
    fill(&mut header.as_old_mut().name, name);
    fill(&mut header.as_old_mut().linkname, link);
    // A ustar header from a layer may carry the start of its old name here.
    if let Some(ustar) = header.as_ustar_mut() {
        ustar.prefix.fill(0);
    }
    header.set_cksum();
    builder.append(header, data)
}

fn write(layers: &[PathBuf], kept: &[Entry], out: impl Write) -> std::result::Result<Flattened, String> {
    let failed = |e: io::Error| format!("cannot write the flattened image: {e}");
    let mut sources = layers.iter().map(File::open).collect::<io::Result<Vec<_>>>().map_err(failed)?;
    let mut builder = tar::Builder::new(BufWriter::new(out));
    let mut flattened = Flattened::default();
    for entry in kept {
        let mut header = entry.header.clone();
        if !entry.xattrs.is_empty() {
            builder.append_pax_extensions(entry.xattrs.iter().map(|(k, v)| (k.as_str(), v.as_slice()))).map_err(failed)?;
        }
        let kind = header.entry_type();
        let name = entry.path.as_bytes();
        if kind.is_symlink() || kind.is_hard_link() {
            let link = entry.link.as_deref().unwrap_or_default().as_bytes();
            append_named(&mut builder, &mut header, name, link, io::empty()).map_err(failed)?;
        } else if kind.is_file() || kind == tar::EntryType::Continuous {
            let size = header.size().map_err(failed)?;
            let source = &mut sources[entry.layer];
            source.seek(SeekFrom::Start(entry.data)).map_err(failed)?;
            append_named(&mut builder, &mut header, name, b"", Read::take(&mut *source, size)).map_err(failed)?;
            flattened.blocks += size.div_ceil(BLOCK);
        } else {
            header.set_size(0);
            append_named(&mut builder, &mut header, name, b"", io::empty()).map_err(failed)?;
        }
        if !entry.is_dir() {
            flattened.files.insert(format!("/{}", entry.path));
        }
        flattened.entries += 1;
    }
    builder.into_inner().and_then(|mut w| w.flush()).map_err(failed)?;
    Ok(flattened)
}

/// mke2fs's version from its `-V` banner (`mke2fs 1.47.1 (20-May-2024)`).
pub fn mke2fs_version(banner: &str) -> Option<(u32, u32, u32)> {
    let version = banner.lines().find_map(|l| l.strip_prefix("mke2fs "))?.split_whitespace().next()?;
    let mut parts = version.split('.').map(|p| p.parse::<u32>().ok());
    Some((parts.next()??, parts.next()??, parts.next().flatten().unwrap_or(0)))
}

/// Whether an mke2fs, by its `-V` banner and a trial, can make a base: it is
/// 1.47.1 or later, and `probe`, a populate from a small tar, succeeds. A
/// build without libarchive passes the version and fails the trial. The
/// trial runs only for a version that could pass; its failure is the reason.
pub async fn mke2fs_ready<F, Fut>(banner: &str, probe: F) -> std::result::Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<(), String>>,
{
    match mke2fs_version(banner) {
        Some(version) if version >= MKE2FS_TARBALL => {}
        found => return Err(format!("mke2fs 1.47.1 or later is needed for tarball input; found {found:?}")),
    }
    probe().await.map_err(|error| format!("mke2fs cannot make a filesystem from a tar (it needs e2fsprogs built with libarchive): {error}"))
}

/// The prefix of a probe's directory in `work`.
const PROBE_PREFIX: &str = "mke2fs-probe-";

/// The trial [`mke2fs_ready`] runs: a one-file tar into a small image in
/// `work`, the same call prepare makes. mke2fs's own words on failure. Its
/// directory goes with it; one a killed process left is [`clear_probes`]'.
pub async fn mke2fs_probe(program: &Path, work: &Path) -> std::result::Result<(), String> {
    let dir = tempfile::Builder::new().prefix(PROBE_PREFIX).tempdir_in(work).map_err(|e| e.to_string())?;
    let tar = dir.path().join("probe.tar");
    let mut builder = tar::Builder::new(File::create(&tar).map_err(|e| e.to_string())?);
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(5);
    builder.append_data(&mut header, "probe", &b"probe"[..]).map_err(|e| e.to_string())?;
    builder.into_inner().and_then(|mut f| f.flush()).map_err(|e| e.to_string())?;
    match mke2fs(program, &dir.path().join("probe.ext4"), 8 << 20, Some((&tar, 64))).await {
        Ok(()) => Ok(()),
        Err(ProtocolError::Internal { provider_error, .. }) => Err(provider_error),
        Err(error) => Err(error.to_string()),
    }
}

/// Removes the probe directories a process that ended mid-probe left in
/// `work`. A module calls it when it configures, before its first probe.
pub fn clear_probes(work: &Path) {
    let Ok(entries) = std::fs::read_dir(work) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(PROBE_PREFIX)
            && let Err(error) = std::fs::remove_dir_all(entry.path())
        {
            tracing::warn!(path = %entry.path().display(), %error, "cannot remove a left-behind mke2fs probe");
        }
    }
}

/// An ext4 filesystem in the file `image`, `bytes` long and sparse, holding
/// `tar` when given, made with the arguments the Hyper-V builder uses too.
pub async fn mke2fs(program: &Path, image: &Path, bytes: u64, tar: Option<(&Path, u64)>) -> Result<()> {
    let file = File::create(image).map_err(|e| internal(format!("cannot create {}", image.display()), e))?;
    file.set_len(bytes).map_err(|e| internal(format!("cannot size {}", image.display()), e))?;
    drop(file);
    let mut command = tokio::process::Command::new(program);
    // A caller that gives up ends mke2fs too, so its files close and its
    // directory can go.
    command.kill_on_drop(true);
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let tar = tar.map(|(tar, inodes)| (text(tar), inodes));
    command.args(drydock_init::builder::mke2fs_arguments(&text(image), tar.as_ref().map(|(tar, inodes)| (tar.as_str(), *inodes))));
    let output = command.output().await.map_err(|e| internal(format!("cannot run {}", program.display()), e))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(image);
        return Err(internal(
            format!("mke2fs failed making {}", image.display()),
            String::from_utf8_lossy(&output.stderr).trim().chars().take(400).collect::<String>(),
        ));
    }
    Ok(())
}

/// The size of a base holding `flattened`: its blocks and an inode's block
/// per entry, a quarter again, and 64 MiB for the journal and metadata, in
/// whole MiB; and an inode count with the same margin.
pub fn base_size(flattened: &Flattened) -> (u64, u64) {
    let blocks = flattened.blocks + flattened.entries;
    let bytes = (blocks * BLOCK + blocks * BLOCK / 4 + (64 << 20)).div_ceil(1 << 20) << 20;
    (bytes, flattened.entries + flattened.entries / 4 + 1024)
}

/// The directories a base must have: the kernel's mount points and the init's.
pub fn base_directories() -> Vec<&'static str> {
    KERNEL_DIRECTORIES.iter().copied().chain(drydock_init::MOUNT_DIRECTORIES).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;

    /// A small path universe whose names nest and collide, so that layers
    /// replace, hide and re-add one another's entries.
    /// `a-b` sorts between `a` and `a/b` by bytes, not by components.
    const PATHS: [&str; 5] = ["a", "a/b", "a/b/c", "a-b", "d"];
    /// Where opaque markers go: paths that hold others.
    const DIRECTORIES: [&str; 2] = ["a", "a/b"];

    #[derive(Clone, Debug, PartialEq)]
    enum Node {
        File(Vec<u8>, u32),
        Dir(u32),
        Link(String),
    }
    #[derive(Clone, Debug)]
    enum Op {
        Put(String, Node),
        HardLink(String, String),
        Whiteout(String),
        Opaque(String),
    }

    fn op(tc: &hegel::TestCase) -> Op {
        let path = PATHS[tc.draw(gs::integers::<usize>().min_value(0).max_value(PATHS.len() - 1))].to_owned();
        let mode = tc.draw(gs::sampled_from(vec![0o644, 0o4755, 0o600]));
        match tc.draw(gs::integers::<u8>().min_value(0).max_value(13)) {
            13 => Op::HardLink(path, PATHS[tc.draw(gs::integers::<usize>().min_value(0).max_value(PATHS.len() - 1))].to_owned()),
            11 | 12 => Op::Opaque(DIRECTORIES[tc.draw(gs::integers::<usize>().min_value(0).max_value(1))].to_owned()),
            0..=2 => Op::Put(path, Node::File(vec![tc.draw(gs::integers::<u8>()); tc.draw(gs::integers::<usize>().max_value(700))], mode)),
            3..=5 => Op::Put(path, Node::Dir(tc.draw(gs::sampled_from(vec![0o755, 0o700])))),
            6 | 7 => Op::Put(path, Node::Link(format!("../t{}", tc.draw(gs::integers::<u8>().max_value(3))))),
            _ => Op::Whiteout(path),
        }
    }

    /// The layer as a tar, its entries in the order drawn.
    fn layer(ops: &[Op]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let put = |builder: &mut tar::Builder<Vec<u8>>, path: String, node: &Node| {
            let mut header = tar::Header::new_gnu();
            header.set_uid(1000);
            header.set_gid(1000);
            header.set_mtime(1);
            match node {
                Node::File(data, mode) => {
                    header.set_mode(*mode);
                    header.set_size(data.len() as u64);
                    builder.append_data(&mut header, path, &data[..]).unwrap();
                }
                Node::Dir(mode) => {
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_mode(*mode);
                    header.set_size(0);
                    builder.append_data(&mut header, path, io::empty()).unwrap();
                }
                Node::Link(target) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_mode(0o777);
                    header.set_size(0);
                    builder.append_link(&mut header, path, target).unwrap();
                }
            }
        };
        for op in ops {
            match op {
                Op::Put(path, node) => put(&mut builder, path.clone(), node),
                Op::HardLink(path, target) => {
                    let mut header = tar::Header::new_gnu();
                    header.set_uid(1000);
                    header.set_gid(1000);
                    header.set_mtime(1);
                    header.set_mode(0o644);
                    header.set_entry_type(tar::EntryType::Link);
                    header.set_size(0);
                    builder.append_link(&mut header, path, target).unwrap();
                }
                Op::Whiteout(path) => {
                    let (parent, name) = parent_and_name(path);
                    put(&mut builder, join(parent, &format!(".wh.{name}")), &Node::File(vec![], 0o644));
                }
                Op::Opaque(path) => put(&mut builder, format!("{path}/.wh..wh..opq"), &Node::File(vec![], 0o644)),
            }
        }
        builder.into_inner().unwrap()
    }

    /// The filesystem the layers make, applied one after another as a
    /// container engine unpacks them: a layer's whiteouts and opaque markers
    /// first remove from what is below, then make their own directories, then its entries go in in tar order;
    /// an entry replaces what was at its path, but a directory over a
    /// directory keeps what that holds; a missing parent, or one that is not
    /// a directory, becomes a 0755 directory.
    fn model(layers: &[Vec<Op>], directories: &[&str]) -> Option<BTreeMap<String, Node>> {
        // Each path's node and the unpacking that put it there.
        let mut fs: BTreeMap<String, (Node, usize)> = BTreeMap::new();
        let mut made = 0;
        let mut put = |fs: &mut BTreeMap<String, (Node, usize)>, path: &str, node: Node| {
            made += 1;
            fs.insert(path.to_owned(), (node, made));
            made
        };
        let remove_under = |fs: &mut BTreeMap<String, (Node, usize)>, path: &str| fs.retain(|p, _| !p.starts_with(&format!("{path}/")));
        let is_dir = |fs: &BTreeMap<String, (Node, usize)>, path: &str| matches!(fs.get(path), Some((Node::Dir(_), _)));
        // Each hard link unpacked: its own unpacking, its target, and the
        // target's unpacking it holds, if it named a file or a symlink.
        let mut links = Vec::new();
        for ops in layers {
            // Whiteouts and opaque markers remove from the layers below only.
            for op in ops {
                match op {
                    Op::Whiteout(path) => {
                        fs.remove(path);
                        remove_under(&mut fs, path);
                    }
                    Op::Opaque(path) => remove_under(&mut fs, path),
                    _ => {}
                }
            }
            for op in ops {
                let directory = match op {
                    Op::Whiteout(path) => parent_and_name(path).0,
                    Op::Opaque(path) => path.as_str(),
                    _ => continue,
                };
                // The marker's directory is made, as a parent is.
                for path in ancestors(directory).chain([directory]).filter(|p| !p.is_empty()) {
                    if !is_dir(&fs, path) {
                        remove_under(&mut fs, path);
                        put(&mut fs, path, Node::Dir(0o755));
                    }
                }
            }
            for op in ops {
                let (path, node, target) = match op {
                    Op::Put(path, node) => (path, node.clone(), None),
                    Op::HardLink(path, target) => match fs.get(target) {
                        Some((node @ (Node::File(..) | Node::Link(_)), at)) => (path, node.clone(), Some((target, Some(*at)))),
                        _ => (path, Node::File(vec![], 0), Some((target, None))),
                    },
                    _ => continue,
                };
                for ancestor in ancestors(path) {
                    if !is_dir(&fs, ancestor) {
                        remove_under(&mut fs, ancestor);
                        put(&mut fs, ancestor, Node::Dir(0o755));
                    }
                }
                if !(matches!(node, Node::Dir(_)) && is_dir(&fs, path)) {
                    remove_under(&mut fs, path);
                }
                let at = put(&mut fs, path, node);
                if let Some((target, held)) = target {
                    links.push((path, at, target, held));
                }
            }
        }
        // A link still standing must still name what it holds.
        for (path, at, target, held) in links {
            let standing = fs.get(path).is_some_and(|(_, now)| *now == at);
            if standing && (held.is_none() || fs.get(target).map(|(_, now)| *now) != held) {
                return None;
            }
        }
        for directory in directories {
            for path in ancestors(directory).chain([*directory]) {
                if !fs.contains_key(path) {
                    put(&mut fs, path, Node::Dir(0o755));
                }
            }
        }
        Some(fs.into_iter().map(|(path, (node, _))| (path, node)).collect())
    }

    // Flattening makes the filesystem applying the layers in order makes,
    // with each directory before what it holds, each hard link after its
    // target, and owners kept; a hard link that would hold something other
    // than its target is refused. The paths nest and collide, so the drawn
    // layers replace, hide, re-add and link one another's entries.
    // An mke2fs can make bases only when it is 1.47.1 or later and its trial
    // populate from a tar succeeds; the trial runs only for such a version,
    // and its failure, mke2fs's words with them, is the reason. Versions are
    // drawn either side of 1.47.1.
    #[hegel::test]
    fn mke2fs_is_ready_only_when_its_tar_trial_succeeds(tc: hegel::TestCase) {
        let version = (
            tc.draw(gs::sampled_from(vec![1u32, 2])),
            tc.draw(gs::sampled_from(vec![46u32, 47, 48])),
            tc.draw(gs::sampled_from(vec![0u32, 1, 4])),
        );
        let banner = format!("mke2fs {}.{}.{} (20-May-2024)\n", version.0, version.1, version.2);
        let trial: std::result::Result<(), String> =
            if tc.draw(gs::booleans()) { Ok(()) } else { Err("you need to compile e2fsprogs without --without-libarchive".into()) };
        let ran = std::cell::Cell::new(false);
        let ready = tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(mke2fs_ready(&banner, || {
            ran.set(true);
            std::future::ready(trial.clone())
        }));
        let recent = version >= MKE2FS_TARBALL;
        assert_eq!(ran.get(), recent);
        assert_eq!(ready.is_ok(), recent && trial.is_ok());
        if let (true, Err(words)) = (recent, &trial) {
            let reason = ready.unwrap_err();
            assert!(reason.contains("libarchive") && reason.contains(words.as_str()), "{reason}");
        }
    }

    // 200 cases, not the profile's 12: a case shows a hiding rule only when
    // its layers happen to stack the right entries, and 200 take a tenth of
    // a second.
    #[hegel::test(test_cases = 200)]
    fn flattening_applies_layers_in_order(tc: hegel::TestCase) {
        let layers: Vec<Vec<Op>> = (0..tc.draw(gs::integers::<usize>().min_value(2).max_value(4)))
            .map(|_| (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(6))).map(|_| op(&tc)).collect())
            .collect();
        let directories = ["opt/drydock/mnt", "tmp"];
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = layers
            .iter()
            .enumerate()
            .map(|(n, ops)| {
                let path = dir.path().join(format!("{n}.tar"));
                std::fs::write(&path, layer(ops)).unwrap();
                path
            })
            .collect();
        let mut out = Vec::new();
        let absolute: Vec<String> = directories.iter().map(|d| format!("/{d}")).collect();
        let absolute: Vec<&str> = absolute.iter().map(String::as_str).collect();
        let Some(expected) = model(&layers, &directories) else {
            assert!(flatten(&paths, &absolute, &mut out).is_err(), "a hard link to what it no longer names is refused");
            return;
        };
        let flattened = flatten(&paths, &absolute, &mut out).unwrap();

        let mut found = BTreeMap::new();
        let mut archive = tar::Archive::new(&out[..]);
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = normal(&entry.path_bytes()).unwrap();
            assert!(ancestors(&path).all(|a| found.contains_key(a)), "{path} comes before its parent");
            let header = entry.header().clone();
            let mode = header.mode().unwrap() & 0o7777;
            let node = match header.entry_type() {
                tar::EntryType::Directory => Node::Dir(mode),
                tar::EntryType::Symlink => Node::Link(String::from_utf8(entry.link_name_bytes().unwrap().into_owned()).unwrap()),
                tar::EntryType::Link => {
                    let target = normal(&entry.link_name_bytes().unwrap()).unwrap();
                    found.get(&target).cloned().unwrap_or_else(|| panic!("hard link {path} comes before its target {target}"))
                }
                _ => {
                    let mut data = Vec::new();
                    entry.read_to_end(&mut data).unwrap();
                    Node::File(data, mode)
                }
            };
            let drawn = matches!(node, Node::File(..) | Node::Link(_)) || mode != 0o755;
            if drawn {
                assert_eq!((header.uid().unwrap(), header.gid().unwrap()), (1000, 1000), "{path} lost its owner");
            }
            assert!(found.insert(path.clone(), node).is_none(), "{path} appears twice");
        }
        assert_eq!(found, expected);
        let files: BTreeSet<String> = found.iter().filter(|(_, n)| !matches!(n, Node::Dir(_))).map(|(p, _)| format!("/{p}")).collect();
        assert_eq!(flattened.files, files);
    }

    // Names and link targets come out of the flattened tar as the bytes the
    // layer held, on every host: a backslash is part of a name (systemd's
    // `system-systemd\x2dcryptsetup.slice`), not a separator, and names and
    // targets too long for the header's fields go through long-name records.
    #[hegel::test]
    fn names_and_link_targets_keep_their_bytes(tc: hegel::TestCase) {
        let draw = |tc: &hegel::TestCase, min: usize| -> String {
            let alphabet = ['a', '\\', '-', 'x', '\u{e9}'];
            let length = tc.draw(gs::integers::<usize>().min_value(min).max_value(130));
            (0..length).map(|_| alphabet[tc.draw(gs::integers::<usize>().min_value(0).max_value(alphabet.len() - 1))]).collect()
        };
        let name = format!("d/{}", draw(&tc, 1));
        let target = draw(&tc, 1);
        let entry = |kind: tar::EntryType| {
            let mut header = tar::Header::new_ustar();
            header.set_entry_type(kind);
            header.set_mode(0o644);
            header.set_size(0);
            header
        };
        let mut builder = tar::Builder::new(Vec::new());
        append_named(&mut builder, &mut entry(tar::EntryType::Directory), b"d", b"", io::empty()).unwrap();
        append_named(&mut builder, &mut entry(tar::EntryType::Regular), name.as_bytes(), b"", io::empty()).unwrap();
        append_named(&mut builder, &mut entry(tar::EntryType::Symlink), b"d/symlink", target.as_bytes(), io::empty()).unwrap();
        append_named(&mut builder, &mut entry(tar::EntryType::Link), b"d/hard", name.as_bytes(), io::empty()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let layer = dir.path().join("layer.tar");
        std::fs::write(&layer, builder.into_inner().unwrap()).unwrap();
        let mut out = Vec::new();
        flatten(&[layer], &[], &mut out).unwrap();

        let mut found = BTreeMap::new();
        for entry in tar::Archive::new(&out[..]).entries().unwrap() {
            let entry = entry.unwrap();
            let link = entry.link_name_bytes().map(|l| l.into_owned());
            found.insert(entry.path_bytes().into_owned(), link);
        }
        let expected = BTreeMap::from([
            (b"d".to_vec(), None),
            (name.clone().into_bytes(), None),
            (b"d/symlink".to_vec(), Some(target.into_bytes())),
            (b"d/hard".to_vec(), Some(name.into_bytes())),
        ]);
        assert_eq!(found, expected);
    }

    // A probe leaves nothing in `work`, whether mke2fs works or not; and the
    // probe directories a killed process left are cleared, while the rest of
    // `work` (a prepare's scratch, say) stays.
    #[tokio::test]
    async fn probes_leave_no_directory_behind() {
        let work = tempfile::tempdir().unwrap();
        let missing = work.path().join("no-such-mke2fs");
        assert!(mke2fs_probe(&missing, work.path()).await.is_err());
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0, "a failed probe leaves its directory");
        let left = work.path().join(format!("{PROBE_PREFIX}killed"));
        std::fs::create_dir_all(left.join("inside")).unwrap();
        std::fs::write(left.join("probe.tar"), b"tar").unwrap();
        std::fs::create_dir(work.path().join("prepare-running")).unwrap();
        clear_probes(work.path());
        let kept: Vec<_> = std::fs::read_dir(work.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(kept, ["prepare-running"]);
    }
}
