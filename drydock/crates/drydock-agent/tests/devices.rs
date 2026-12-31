//! What a vessel says of its graphics cards, read from a stand-in for the
//! driver's program and for the vessel's control group.
#![cfg(target_os = "linux")]
mod support;
use drydock_agent::Agent;
use std::os::unix::fs::PermissionsExt;
use support::*;

// #5975: a card's memory is its total less what the driver reserves, and the
// vessel is limited only where its own control group says so.
#[tokio::test]
async fn a_vessel_says_what_its_card_has_and_whether_it_is_limited() {
    let card = "echo 00000000:01:00.0, 24564, 435";
    let region = "nvidia/00000000:01:00.0/vidmem";
    for (limits, can, limited) in [
        (Some(format!("{region} max\n")), true, false),
        (Some(format!("{region} 1073741824\n")), true, true),
        (Some("nvidia/00000000:02:00.0/vidmem 1073741824\n".into()), false, false),
        (None, false, false),
    ] {
        let h = harness_with(false, "test-build", |guest, dir| {
            let (program, file) = (dir.join("nvidia-smi"), dir.join("dmem.max"));
            std::fs::write(&program, format!("#!/bin/sh\n{card}\n")).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            if let Some(limits) = &limits {
                std::fs::write(&file, limits).unwrap();
            }
            Agent::new(guest, "test-build".into(), dir.join("agent")).with_device_system(program, file)
        })
        .await;
        let devices = h.client.devices().await.unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!((devices[0].memory_bytes, devices[0].limits, devices[0].limited), (Some(24129 << 20), can, limited), "{limits:?}");
    }
}
