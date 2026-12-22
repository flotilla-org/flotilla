//! The user a vessel's image declares, checked through the vessel's agent: a
//! process started as that user runs as it, unprivileged, with a home it can
//! write.
use super::*;

const NAME: &str = "image_user";

/// `uid:gid` of the declared user `$1`, as the vessel's own accounts say.
const RESOLVE: &str = "set -e; user=${1%%:*}; case $1 in *:*) group=${1#*:};; *) group=;; esac
uid=$(id -u \"$user\"); gid=$(id -g \"$user\")
case $group in '') ;; *[!0-9]*) gid=$(getent group \"$group\" | cut -d: -f3);; *) gid=$group;; esac
printf %s:%s \"$uid\" \"$gid\"";

/// What the process sees of itself, a line each: its ids, its effective and
/// permitted capabilities, and whether it can write its home.
const PROBE: &str = "printf '%s:%s\\n' \"$(id -u)\" \"$(id -g)\"
while read -r key value; do case $key in CapEff:|CapPrm:) printf '%s ' \"$value\";; esac; done < /proc/self/status; echo
[ -d \"$HOME\" ] && [ -w \"$HOME\" ] && echo home || echo no-home";

pub(super) async fn image_user(target: &Target<'_>, environment: &Environment, report: &mut Report) {
    let (client, provider) = (target.client, target.provider);
    let declared = match client.inspect(provider, &environment.id).await {
        Ok(row) => row.image_user,
        Err(error) => return report.record(NAME, Err(error.category())),
    };
    let declared = match declared.as_deref() {
        None => return report.not_applicable(NAME, "the module does not report the user an image declares"),
        Some("") => return report.not_applicable(NAME, "not checked: the image declares no user"),
        Some(declared) => declared,
    };
    match client.reach(provider, &environment.id).await {
        Ok(Reach::Relay { .. }) if target.caps.agent => {}
        Ok(_) => return report.not_applicable(NAME, "not checked: the run reaches a vessel's agent only through a relay"),
        Err(error) => return report.record(NAME, Err(error.category())),
    }
    let limit = Duration::from_secs(target.options.timeouts.probe_seconds);
    let checked = tokio::time::timeout(limit, runs_as(client, provider, &environment.id, declared)).await;
    report.record(NAME, checked.unwrap_or_else(|elapsed| Err(elapsed.category())))
}

async fn runs_as(client: &Client, provider: &str, id: &str, declared: &str) -> Result<()> {
    let relay = || async { client.relay(provider, id).await.map_err(SafeError::category) };
    let hello = agent_hello(relay().await?).await?;
    let fingerprint = hello["fingerprint"].as_str().ok_or("the agent's hello has no fingerprint")?.to_owned();
    let agent = drydock_agent::Client::connect(Box::new(relay().await?), fingerprint).await.map_err(SafeError::category)?;
    let run = |script: &str, user: Option<User>| {
        let exec = drydock_agent::Exec { user, ..drydock_agent::Exec::new("sh", ["-c", script, "sh", declared]) };
        let agent = &agent;
        async move {
            let (stdout, _, status) = agent.run(exec, 4096).await.map_err(|error| error.to_string())?;
            Ok::<_, String>((String::from_utf8_lossy(&stdout).into_owned(), status.success()))
        }
    };
    let (ids, resolved) = run(RESOLVE, None).await?;
    let user = User::try_from(ids).ok().filter(|_| resolved).ok_or("the image declares a user it does not have")?;
    require(user.uid != 0, "the image declares root")?;
    let (seen, _) = run(PROBE, Some(user)).await?;
    let mut lines = seen.lines();
    require(lines.next() == Some(&String::from(user)), "the process does not run as the declared user")?;
    let capabilities: Vec<_> = lines.next().unwrap_or_default().split_whitespace().collect();
    require(capabilities.len() == 2 && capabilities.iter().all(|set| set.bytes().all(|b| b == b'0')), "the process holds capabilities")?;
    require(lines.next() == Some("home"), "the declared user has no home it can write")
}
