//! The storage a provider declares, checked with storage the run names: a
//! provision with a mount, attach and detach where declared, and a second
//! environment mounting it after the first is destroyed, which shows destroy
//! left it in place.
use super::*;

/// Each declared kind is checked when the run names storage of that kind.
pub(super) async fn storage(target: &Target<'_>, report: &mut Report, owned: &mut Owned) {
    if target.caps.storage.is_empty() {
        report.not_applicable("storage", "the provider declares no storage");
    }
    for declared in &target.caps.storage {
        let name = format!("storage_{}", declared.kind);
        match target.options.storage.iter().find(|s| s.kind() == declared.kind) {
            Some(storage) => {
                if !declared.attach.contains(&Attach::Running) {
                    report.not_applicable(&format!("{name}_attach"), "the provider attaches it only in a provision");
                }
                report.record(&name, kind(target, declared, storage, owned).await)
            }
            None => report.not_applicable(&name, &format!("not checked: the run names no {} storage", declared.kind)),
        }
    }
}

async fn kind(target: &Target<'_>, declared: &StorageDeclaration, storage: &Storage, owned: &mut Owned) -> Result<()> {
    let (client, provider) = (target.client, target.provider);
    let path = match storage {
        Storage::HostPath { path } => path.clone(),
        Storage::Volume { .. } => "/mnt/drydock-conformance".into(),
    };
    let mount = Mount { storage: storage.clone(), target: path.clone(), read_only: false };
    let at_provision = declared.attach.contains(&Attach::Provision);
    for round in ["first", "after-destroy"] {
        let label = owned.label(ProbeLabel::Auxiliary(format!("storage-{}-{round}", declared.kind)));
        let mounts = if at_provision { vec![mount.clone()] } else { vec![] };
        let request = ProvisionRequest { label, mounts, ..target.options.request.clone() };
        let provisioned = client.provision(provider, &request).await.map_err(|e| {
            if let Left::Made { id, .. } = &e.left {
                owned.insert(id.clone());
            }
            format!("{round} provision: {}", e.category())
        })?;
        let id = provisioned.into_inner().id;
        owned.insert(id.clone());
        let attach = || async { client.attach(provider, &id, &mount).await.map_err(SafeError::category) };
        if !at_provision {
            require(matches!(attach().await?, Provisioned::Created(_)), "attaching a new mount must answer created")?;
        }
        mounted(client, provider, &id, &mount, true).await?;
        if let (Storage::HostPath { .. }, Some(true), Some(owner)) = (storage, target.caps.remaps_users, target.options.storage_owner) {
            let row = client.inspect(provider, &id).await.map_err(SafeError::category)?;
            let stated = row.mounts.iter().flatten().find(|m| m.mount == mount).and_then(|m| m.owner);
            require(stated == Some(owner), "the mount's owner is not the one the guest sees")?;
        }
        if round == "first" && declared.attach.contains(&Attach::Running) {
            client.detach(provider, &id, &path).await.map_err(SafeError::category)?;
            mounted(client, provider, &id, &mount, false).await?;
            let again = client.detach(provider, &id, &path).await;
            require(matches!(again, Err(Error::Protocol(ProtocolError::NotFound { .. }))), "detaching nothing must be not found")?;
            require(matches!(attach().await?, Provisioned::Created(_)), "attaching a new mount must answer created")?;
            require(matches!(attach().await?, Provisioned::Existing(_)), "attaching the same mount again must answer existing")?;
        }
        client.destroy(provider, &id).await.map_err(SafeError::category)?;
    }
    Ok(())
}

/// Whether inspect reports `mount`, where the provider reports mounts at all.
async fn mounted(client: &Client, provider: &str, id: &str, mount: &Mount, present: bool) -> Result<()> {
    let row = client.inspect(provider, id).await.map_err(SafeError::category)?;
    let Some(mounts) = row.mounts else { return Ok(()) };
    let reported = mounts.iter().any(|m| m.mount == *mount);
    require(reported == present, if present { "the mount is not reported" } else { "a detached mount is still reported" })
}
