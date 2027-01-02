//! What the agent says as it panics leads to the code, in a program stripped of its symbols or not.
#![cfg(target_os = "linux")]
#[path = "../src/crash.rs"]
mod crash;
use sha2::{Digest, Sha256};
use std::process::Command;

#[inline(never)]
fn the_call_that_fails() {
    std::hint::black_box(());
    panic!("as asked");
}

// The test runs its own program again to panic in it, then reads the calls with binutils as README.md says.
#[test]
fn a_panic_names_its_calls() {
    if std::env::var_os("CRASH").is_some() {
        crash::report();
        the_call_that_fails();
    }
    let program = std::env::current_exe().unwrap();
    let crashed = Command::new(&program).args(["--exact", "--nocapture", "a_panic_names_its_calls"]).env("CRASH", "1").output().unwrap();
    let said = String::from_utf8(crashed.stderr).unwrap();
    assert!(said.contains("as asked"), "{said}");
    let fingerprint = format!("{:x}", Sha256::digest(std::fs::read(&program).unwrap()));
    let (_, calls) = said.split_once(&format!("drydock-agent {fingerprint} calls: ")).expect(&said);
    let calls = calls.lines().next().unwrap().split(' ');
    let read = Command::new("addr2line").args(["-C", "-f", "-e"]).arg(&program).args(calls).output().unwrap();
    let named = String::from_utf8(read.stdout).unwrap();
    assert!(named.contains("the_call_that_fails"), "{said}{named}");
}
