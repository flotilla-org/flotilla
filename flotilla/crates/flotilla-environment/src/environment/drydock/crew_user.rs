//! Whom a vessel's processes run as: an unprivileged user its mounts or its image names. A
//! vessel without one is refused, naming what is missing; the guest's root is never a crew's.
use flotilla_provider_runtime::ChannelLabel;
use flotilla_resources::EnvironmentUser;

use super::{wire, AgentRunner, CommandRunner, Path};

/// The unprivileged user owning every one of `mounts` as the vessel sees them, none without
/// any: their owner `user` on an engine that keeps users as they are, or the owner the engine
/// reports on one that remaps them. Mounts without one cannot be worked in.
pub(super) fn mounts_owner(
    remaps_users: Option<bool>,
    user: Option<EnvironmentUser>,
    mounts: &[wire::Mount],
    environment: &wire::Environment,
) -> Result<Option<EnvironmentUser>, String> {
    let owner = match remaps_users {
        _ if mounts.is_empty() => return Ok(user.filter(|user| user.uid != 0)),
        Some(false) => user.ok_or("the mounts' owner is not known")?,
        Some(true) => {
            let reported = environment.mounts.as_deref().unwrap_or_default();
            let owner = |mount: &wire::Mount| reported.iter().find(|mounted| mounted.target == mount.target)?.owner;
            let first = owner(&mounts[0]).filter(|first| mounts.iter().all(|mount| owner(mount) == Some(*first)));
            first.ok_or("the engine remaps users and does not report one user owning every mount")?
        }
        None => return Err("the engine does not say whether it remaps users".into()),
    };
    match owner.uid {
        0 => Err("only root could work in the mounts".into()),
        _ => Ok(Some(owner)),
    }
}

/// `uid:gid` of the user `$1` in the vessel's own accounts, as a container engine resolves an
/// image's `User`: a name or number for the user and the group, the group by default the
/// user's own, and a uid without an account in group 0. Fails where it has no such user or group.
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

/// The unprivileged user `image` declares, as its vessel knows it, from what drydock's `module`
/// reports of it.
pub(super) async fn declared(agent: &AgentRunner, image: &str, module: &str, declared: Option<&str>) -> Result<EnvironmentUser, String> {
    let declared = match declared {
        None => {
            return Err(format!(
                "no user for the crew: drydock's `{module}` module does not report which user image {image} declares; a crew never runs as root"
            ))
        }
        Some("") => {
            return Err(format!(
                "no user for the crew: image {image} declares none; a crew never runs as root, so the image needs a `USER` that is not root"
            ))
        }
        Some(declared) => declared,
    };
    let resolved = agent
        .run_output("sh", &["-c", RESOLVE, "sh", declared], Path::new("/"), &ChannelLabel::Default)
        .await
        .map_err(|error| format!("look up the user `{declared}` of image {image}: {error}"))?;
    let user = resolved
        .success()
        .then(|| parse(&resolved.stdout))
        .flatten()
        .ok_or_else(|| format!("no user for the crew: image {image} declares the user `{declared}`, which it has no account for"))?;
    match user.uid {
        0 => Err(format!(
            "no user for the crew: image {image} declares `{declared}`, which is root; a crew never runs as root, so the image needs a `USER` that is not root"
        )),
        _ => Ok(user),
    }
}

/// Refuses a vessel on its host's own filesystem whose agent runs as root.
pub(super) async fn unprivileged_agent(agent: &AgentRunner, instance: &str) -> Result<(), String> {
    let uid = agent
        .run("id", &["-u"], Path::new("/"), &ChannelLabel::Default)
        .await
        .map_err(|error| format!("read the vessel's user: {error}"))?;
    refuse_root(uid.trim(), instance)
}

fn refuse_root(uid: &str, instance: &str) -> Result<(), String> {
    match uid {
        "0" => Err(format!("no user for the crew: `{instance}` runs its vessels on its host as root, and a crew never runs as root")),
        _ => Ok(()),
    }
}

fn parse(ids: &str) -> Option<EnvironmentUser> {
    let (uid, gid) = ids.split_once(':')?;
    Some(EnvironmentUser { uid: uid.parse().ok()?, gid: gid.parse().ok()? })
}

#[cfg(test)]
mod tests {
    // The stand-in vessel's agent is this test, which is rarely root.
    #[test]
    fn a_host_filesystem_vessel_whose_agent_is_root_is_refused() {
        assert!(super::refuse_root("0", "desk").unwrap_err().contains("`desk` runs its vessels on its host as root"));
        assert_eq!(super::refuse_root("1000", "desk"), Ok(()));
    }
}
