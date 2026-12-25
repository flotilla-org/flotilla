//! The user a vessel's image declares, checked through the vessel's agent: a
//! process started as that user runs as it, unprivileged, with a home it can
//! write.
use super::*;
use crate::agent::{AGENT_SOCKET, AgentReach};
use std::{path::Path, sync::Mutex};

const NAME: &str = "image_user";

/// `uid:gid` of the declared user `$1` in the vessel's own accounts, as a container engine
/// resolves an image's `User`: the group is by default the user's own, and 0 for a uid without an
/// account. Fails where the vessel has no such user or group.
const RESOLVE: &str = r#"user=${1%%:*}; uid=; gid=0; case $1 in *:*) group=${1#*:};; *) group=;; esac
case $user in *[!0-9]*) ;; *) uid=$user;; esac
if [ -r /etc/passwd ]; then while IFS=: read -r name _ id primary _; do
if [ "$name" = "$user" ] || [ "$id" = "$user" ]; then uid=$id; gid=$primary; break; fi; done < /etc/passwd; fi
[ -n "$uid" ] || exit 1
if [ -n "$group" ]; then
gid=; case $group in *[!0-9]*) ;; *) gid=$group;; esac
if [ -r /etc/group ]; then while IFS=: read -r name _ id _; do
if [ "$name" = "$group" ]; then gid=$id; break; fi; done < /etc/group; fi
[ -n "$gid" ] || exit 1; fi
printf %s:%s "$uid" "$gid""#;

/// What the process sees of itself, a line each: its ids, its effective and
/// permitted capabilities, and whether it can write its home.
const PROBE: &str = "printf '%s:%s\\n' \"$(id -u)\" \"$(id -g)\"
while read -r key value; do case $key in CapEff:|CapPrm:) printf '%s ' \"$value\";; esac; done < /proc/self/status; echo
[ -d \"$HOME\" ] && [ -w \"$HOME\" ] && echo home || echo no-home";

pub(super) async fn image_user(target: &Target<'_>, environment: &Environment, reach: &AgentReach, report: &mut Report) {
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
    if !target.caps.agent {
        return report.not_applicable(NAME, "not checked: the provider's vessels run no agent");
    }
    let limit = Duration::from_secs(target.options.timeouts.probe_seconds);
    let checked = tokio::time::timeout(limit, runs_as(target, reach, &environment.id, declared)).await;
    report.record(NAME, checked.unwrap_or_else(|elapsed| Err(elapsed.category())))
}

async fn runs_as(target: &Target<'_>, reach: &AgentReach, id: &str, declared: &str) -> Result<()> {
    // A reach may put its credentials in an error, which the report shows.
    let masker = Mutex::default();
    let open = || async {
        // An SSH reach's minted user is its credential, as Daytona's is, so no key is offered.
        let opened = reach.open(target.client, target.provider, id, Path::new("/dev/null"), Path::new(AGENT_SOCKET), &masker).await;
        opened.map(|(stream, _)| stream).map_err(|error| masker.lock().unwrap().text(&error.to_string()))
    };
    let hello = agent_hello(open().await?).await?;
    let fingerprint = hello["fingerprint"].as_str().ok_or("the agent's hello has no fingerprint")?.to_owned();
    let agent = drydock_agent::Client::connect(open().await?, fingerprint).await.map_err(SafeError::category)?;
    let run = |script: &str, user: Option<User>| {
        let exec = drydock_agent::Exec { user, ..drydock_agent::Exec::new("sh", ["-c", script, "sh", declared]) };
        let agent = &agent;
        async move {
            let (stdout, _, status) = agent.run(exec, 4096).await.map_err(|error| error.to_string())?;
            Ok::<_, String>((String::from_utf8_lossy(&stdout).into_owned(), status.success()))
        }
    };
    // Started as the image's user, the agent could still start this one process, but no other
    // user's. On a host's own filesystem it runs as the host's user.
    let (agent_uid, _) = run("id -u", None).await?;
    require(target.caps.host_filesystem || agent_uid.trim() == "0", "the vessel's agent does not run as root")?;
    let (ids, resolved) = run(RESOLVE, None).await?;
    let user = User::try_from(ids).ok().filter(|_| resolved).ok_or("the image declares a user it does not have")?;
    require(user.uid != 0, "the image declares root")?;
    let (seen, _) = run(PROBE, Some(user)).await?;
    unprivileged(&seen, user)
}

/// Whether what [`PROBE`] saw is an unprivileged process of `user`'s.
fn unprivileged(seen: &str, user: User) -> Result<()> {
    let mut lines = seen.lines();
    require(lines.next() == Some(&String::from(user)), "the process does not run as the declared user")?;
    let capabilities: Vec<_> = lines.next().unwrap_or_default().split_whitespace().collect();
    require(capabilities.len() == 2 && capabilities.iter().all(|set| set.bytes().all(|b| b == b'0')), "the process holds capabilities")?;
    require(lines.next() == Some("home"), "the declared user has no home it can write")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Only a root agent could start such processes, so what they would print is given here.
    #[test]
    fn a_process_of_another_user_or_with_privileges_fails() {
        let user = User { uid: 1001, gid: 1002 };
        let none = "0000000000000000 0000000000000000";
        assert!(unprivileged(&format!("1001:1002\n{none}\nhome\n"), user).is_ok());
        for seen in [
            String::new(),
            format!("0:0\n{none}\nhome\n"),
            format!("1001:0\n{none}\nhome\n"),
            "1001:1002\n0000000000001000 0000000000001000\nhome\n".into(),
            "1001:1002\n0000000000000000 0000000000001000\nhome\n".into(),
            "1001:1002\n\nhome\n".into(),
            format!("1001:1002\n{none}\nno-home\n"),
        ] {
            assert!(unprivileged(&seen, user).is_err(), "{seen}");
        }
    }
}
