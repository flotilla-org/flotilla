# Trial: Sprites' relay as WASM (flotilla#6057, step 2)

Not for merging. The relay's code (`relay/`) is built twice: into the harness, and into a
component (`guest/`) whose WebSocket the harness provides. A server on loopback plays Sprites'
exec WebSocket, only to try the path.

    rustup target add wasm32-wasip3
    cargo build --release -p guest --target wasm32-wasip3 && cargo build --release -p harness
    H="target/release/harness target/wasm32-wasip3/release/guest.wasm"
    $H checks; NO_HUGE_PAGES=1 $H speed; NO_HUGE_PAGES=1 $H long 300

The results are a comment on the issue.
