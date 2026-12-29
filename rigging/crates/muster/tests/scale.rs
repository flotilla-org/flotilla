//! Prints how long a large fleet takes. `cargo test -p muster --test scale -- --ignored --nocapture`

mod common;

use std::time::Instant;

use common::*;
use muster::{Keeper, RosterAction};

#[test]
#[ignore = "a measurement"]
fn a_large_fleet() {
    let mut keeper = keeper();
    let robert = person(&mut keeper, "kiwi");
    let lab = fleet(&mut keeper, "lab", &robert, "robert", "kiwi");
    for n in 0..50 {
        let device = format!("d{n}");
        let new = person(&mut keeper, &device);
        add_person(&mut keeper, &lab, (&robert, "kiwi"), (&new, &device), &device);
        add_device(&mut keeper, &new, &device, &format!("{device} phone"));
    }
    let start = Instant::now();
    for n in 0..450 {
        let offer = worker_offer(&lab, agent(&format!("a{n}"), project("flotilla")));
        let change = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::AddWorker { offer }).expect("a draft");
        keep(&mut keeper, change);
    }
    println!("450 workers added one by one: {:?}", start.elapsed());
    let start = Instant::now();
    let answers = (0..100).filter(|n| keeper.who(&lab, &key(&format!("a{n}")).fingerprint()) != muster::Who::NotKnown).count();
    println!("100 lookups ({answers} found): {:?}", start.elapsed());
    let mut peer = common::keeper();
    let start = Instant::now();
    let count = sync(&keeper, &mut peer, &lab);
    println!("{count} changes taken at once: {:?}", start.elapsed());
    let start = Instant::now();
    Keeper::open(keeper.into_store()).expect("what it kept");
    println!("opened again: {:?}", start.elapsed());
}
