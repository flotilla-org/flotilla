use super::*;

/// A version of the tools: what `cli` and `cleat` in it hold.
type Tools = [&'static str; 2];

/// Publishes `tools` below `host`, as a daemon does at each start, and the tool that puts them
/// below `vessel`.
fn published(host: &Path, tools: Tools, vessel: &Path) -> EnvironmentTool {
    use crate::environment::{EnvironmentToolAsset, EnvironmentToolAssetAccess::ReadOnly, EnvironmentToolAssetKind::Directory};
    let composition = crate::composition::flotilla_tools();
    let release = host.join("release");
    std::fs::create_dir_all(&release).unwrap();
    let files = ["flotilla", "cleat"].into_iter().zip(tools).map(|(name, contents)| {
        std::fs::write(release.join(name), contents).unwrap();
        (Path::new("bin").join(name), release.join(name), format!("{:x}", Sha256::digest(contents)))
    });
    let version = crate::tools::Version::new(composition, files);
    crate::tools::publish(&host.join("fleet"), &version).unwrap();
    // Only what this version holds is laid out.
    let directories = version.directories().filter(|directory| host.join("fleet").join(directory).exists());
    directories.fold(EnvironmentTool::new("tools", vessel.join("bin/flotilla")), |tool, directory| {
        let (source, target) = (host.join("fleet").join(directory), vessel.join(directory));
        tool.with_asset(EnvironmentToolAsset::new(source, target, Directory, ReadOnly, "tools"))
    })
}

fn installed(vessel: &Path) -> [Option<String>; 2] {
    ["flotilla", "cleat"].map(|name| std::fs::read_to_string(vessel.join("bin").join(name)).ok())
}

/// The inode of each file of the tools `vessel` has: a file sent again has a new one.
fn inodes(vessel: &Path) -> BTreeMap<PathBuf, u64> {
    use std::os::unix::fs::MetadataExt;
    let current = vessel.join("tools/current/bin");
    let files = std::fs::read_dir(current).unwrap().map(|entry| entry.unwrap().path());
    files.map(|path| (path.clone(), std::fs::metadata(path).unwrap().ino())).collect()
}

/// Breaks a send of `tool` off part way: something sits in the vessel where a file goes.
async fn interrupt(runner: &AgentRunner, tool: &EnvironmentTool, host: &Path, vessel: &Path) {
    let version = std::fs::read_link(host.join("fleet/tools/current")).unwrap();
    let blocked = vessel.join("tools").join(version).join("bin/flotilla");
    let _ = std::fs::remove_file(&blocked);
    std::fs::create_dir_all(blocked.join("occupied")).unwrap();
    let _ = runner.push_tools(std::slice::from_ref(tool)).await;
    std::fs::remove_dir_all(blocked).unwrap();
}

// #5626: a daemon that restarts onto the version its vessels have reads and sends no tool file,
// however many vessels there are. An update reaches each of them where it runs, and one whose
// update broke off keeps the version it had until the next pass completes it.
#[tokio::test]
async fn a_restart_sends_nothing_and_an_update_reaches_every_running_vessel() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let host = directory.path().join("host");
    let vessels = ["a", "b", "c"].map(|name| (memory::MemoryAgent::new(), directory.path().join(name)));
    let handle = |agent: &Arc<memory::MemoryAgent>| AgentRunner::without_attach_forwards(agent.clone());
    for (agent, vessel) in &vessels {
        handle(agent).push_tools(&[published(&host, ["one", "one"], vessel)]).await.unwrap();
    }
    let before = vessels.each_ref().map(|(_, vessel)| inodes(vessel));

    let readable = |mode| {
        for entry in std::fs::read_dir(host.join("fleet/tools/current/bin")).unwrap() {
            std::fs::set_permissions(entry.unwrap().path(), std::fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    readable(0o000);
    for (agent, vessel) in &vessels {
        handle(agent).push_tools(&[published(&host, ["one", "one"], vessel)]).await.expect("no tool file is read");
    }
    readable(0o755);
    assert_eq!(vessels.each_ref().map(|(_, vessel)| inodes(vessel)), before, "no tool file is sent");

    let one = Some("one".to_owned());
    let (agent, vessel) = &vessels[1];
    interrupt(&handle(agent), &published(&host, ["two", "one"], vessel), &host, vessel).await;
    assert_eq!(installed(vessel), [one.clone(), one.clone()], "a send that broke off changes nothing");
    for (agent, vessel) in &vessels {
        handle(agent).push_tools(&[published(&host, ["two", "one"], vessel)]).await.unwrap();
        assert_eq!(installed(vessel), [Some("two".into()), one.clone()]);
    }
}

// Whatever versions a vessel was given before, by this daemon or an earlier one, and whichever of
// those sends broke off, it always has one version whole, and a send that succeeds leaves it with
// the version sent.
#[hegel::test]
fn a_push_brings_any_vessel_to_its_version(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let directory = tempfile::tempdir().unwrap();
    let (host, vessel) = (directory.path().join("host"), directory.path().join("vessel"));
    let agent = memory::MemoryAgent::new();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let mut held = [None, None];
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(10)) {
            let versions: [Tools; 3] = [["one", "one"], ["two", "one"], ["two", "two"]];
            let tools = versions[tc.draw(gs::integers::<usize>().max_value(2))];
            let runner = AgentRunner::without_attach_forwards(agent.clone());
            let tool = published(&host, tools, &vessel);
            let wanted = tools.map(|contents| Some(contents.to_owned()));
            if held != wanted && tc.draw(gs::booleans()) {
                interrupt(&runner, &tool, &host, &vessel).await;
            } else {
                runner.push_tools(&[tool]).await.unwrap();
                held = wanted;
            }
            assert_eq!(installed(&vessel), held);
        }
    });
}

// #5956: a handle's connection keeps its number while it lasts, however often its agent is asked or
// found healthy. One made anew has another, by the same handle or by the next one to the same agent.
#[tokio::test]
async fn a_connection_made_anew_has_another_number() {
    let agent = memory::MemoryAgent::new();
    let handle = || Arc::new(AgentRunner::without_attach_forwards(agent.clone()));
    let first = handle();
    first.ready().await.unwrap();
    let connected = first.connection();
    first.healthy().await.unwrap();
    first.ready().await.unwrap();
    assert_eq!(first.connection(), connected);

    first.disconnect().await;
    first.ready().await.unwrap();
    let again = first.connection();
    let next = handle();
    next.ready().await.unwrap();
    assert_eq!(std::collections::BTreeSet::from([connected, again, next.connection()]).len(), 3);
}

/// A vessel that is gone: nothing there ever answers.
struct Gone;

#[async_trait]
impl AgentConnector for Gone {
    async fn connect(&self) -> Result<Arc<dyn AgentClient>, VesselError> {
        std::future::pending().await
    }
}

// A vessel's teardown closes its agent's handle once the vessel is gone. One that a look is just then
// connecting is closed at once, and the look told so.
#[tokio::test(start_paused = true)]
async fn closing_a_handle_gives_up_a_connection_being_made() {
    let runner = Arc::new(AgentRunner::without_attach_forwards(Arc::new(Gone)));
    let mut look = Box::pin(runner.ready());
    assert!(futures::poll!(&mut look).is_pending());
    let (closed, look) = tokio::time::timeout(Duration::from_secs(1), futures::future::join(runner.close(), look))
        .await
        .map_or((false, None), |((), look)| (true, Some(look)));
    assert!(closed, "closing waits for the connection");
    assert!(look.expect("ended").expect_err("closed").to_string().contains("closed"));
}
