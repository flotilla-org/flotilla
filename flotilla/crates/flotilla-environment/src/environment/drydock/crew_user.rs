//! Whom a vessel's processes run as: an unprivileged user its mounts or its image names. A
//! vessel without one is refused, naming what is missing; the guest's root is never a crew's.
//! That user may be one its image does not know, so the home it works in is settled here too.
use std::{path::Path, sync::Arc};

use flotilla_resources::EnvironmentUser;

use super::{wire, AgentRunner, VesselAgent, VesselError};

/// The unprivileged user owning every one of `mounts` as the vessel sees them, none without
/// any: their owner `user` on an engine that keeps users as they are, or the owner the engine
/// reports on one that remaps them. Mounts without one cannot be worked in.
pub(super) fn mounts_owner(
    remaps_users: Option<bool>,
    user: Option<EnvironmentUser>,
    mounts: &[wire::Mount],
    environment: &wire::Environment,
) -> Result<Option<EnvironmentUser>, String> {
    if mounts.is_empty() {
        return Ok(user.filter(|user| user.uid != 0));
    }
    // A vessel an earlier try made without them is found with none.
    if environment.mounts.as_ref().is_some_and(|held| mounts.iter().any(|mount| held.iter().all(|held| held.target != mount.target))) {
        return Err("the vessel was made without them".into());
    }
    let owner = match remaps_users {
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
pub(super) async fn declared(
    agent: &Arc<AgentRunner>,
    image: &str,
    module: &str,
    declared: Option<&str>,
) -> Result<EnvironmentUser, VesselError> {
    let declared = match declared {
        None => {
            return Err(format!(
                "no user for the crew: drydock's `{module}` module does not report which user image {image} declares; a crew never runs as root"
            )
            .into())
        }
        Some("") => {
            return Err(format!(
                "no user for the crew: image {image} declares none; a crew never runs as root, so the image needs a `USER` that is not root"
            )
            .into())
        }
        Some(declared) => declared,
    };
    let resolved = agent
        .run_command("sh", &["-c", RESOLVE, "sh", declared])
        .await
        .map_err(|error| error.within(format_args!("look up the user `{declared}` of image {image}")))?;
    let user = resolved
        .success()
        .then(|| parse(&resolved.stdout))
        .flatten()
        .ok_or_else(|| format!("no user for the crew: image {image} declares the user `{declared}`, which it has no account for"))?;
    match user.uid {
        0 => Err(format!(
            "no user for the crew: image {image} declares `{declared}`, which is root; a crew never runs as root, so the image needs a `USER` that is not root"
        )
        .into()),
        _ => Ok(user),
    }
}

/// Prints the home `$1`, or without one the process's own, if its user can work in it.
const USABLE_HOME: &str = r#"home=${1:-${HOME-}}; [ -d "$home" ] && [ -w "$home" ] && [ -x "$home" ] && printf %s "$home""#;

/// A home the vessel's `user` can write to: the one `chosen` for it, else the one `image` gives
/// it, else, where the image does not know the user or its home is not the user's to write, one
/// made for it in `homes`. A `chosen` home that is unusable is refused, never replaced.
pub(super) async fn home(
    agent: &Arc<AgentRunner>,
    image: &str,
    user: EnvironmentUser,
    chosen: Option<&str>,
    homes: &Path,
) -> Result<String, VesselError> {
    let refused = |error: VesselError| error.within(format_args!("no home for the crew: uid {} of image {image}", user.uid));
    let usable = async |home: &str| {
        let found = agent.run_command("sh", &["-c", USABLE_HOME, "sh", home]).await.map_err(refused)?;
        Ok::<_, VesselError>(found.success().then_some(found.stdout))
    };
    if let Some(home) = usable(chosen.unwrap_or_default()).await? {
        return Ok(home);
    }
    if let Some(chosen) = chosen {
        return Err(refused(format!("HOME is set to `{chosen}`, which is not a directory it can write to").into()));
    }
    let made = homes.join(user.uid.to_string());
    VesselAgent::create_dir(agent, &made, 0o700).await.map_err(refused)?;
    // The agent makes it as root, also below a directory the image closes to its other users.
    let made = made.display().to_string();
    usable(&made).await?.ok_or_else(|| refused(format!("it cannot write to `{made}`, made for it").into()))
}

/// Refuses a vessel on its host's own filesystem whose agent runs as root.
pub(super) async fn unprivileged_agent(agent: &Arc<AgentRunner>, instance: &str) -> Result<(), VesselError> {
    let uid = agent
        .run_command("id", &["-u"])
        .await
        .and_then(|output| Ok(output.into_result("id")?))
        .map_err(|error| error.within("read the vessel's user"))?;
    Ok(refuse_root(uid.trim(), instance)?)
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
