// The page's side of crates/cleat-client-web: its WebSocket, its clock and its keys.
import init, { Step, Terminal } from "./wasm/cleat_client_web.js";

await init();
const session = new URLSearchParams(location.search).get("session");
const terminal = new Terminal(session, 80, 24);
const status = document.querySelector("#status");
const screen = document.querySelector("#screen");
let socket;
let timer;

function connect() {
  const opened = new WebSocket(new URL("/cleat", location.href));
  opened.binaryType = "arraybuffer";
  let reason = "the socket closed";
  opened.onopen = () => {
    terminal.opened();
    run();
  };
  opened.onmessage = ({ data }) => {
    try {
      terminal.received(performance.now(), new Uint8Array(data));
    } catch (error) {
      reason = String(error);
      opened.close();
    }
    run();
  };
  opened.onclose = () => {
    terminal.closed(performance.now(), reason);
    run();
  };
  socket = opened;
}

function run() {
  for (;;) {
    const step = terminal.step(performance.now());
    if (step === Step.Connect) connect();
    else if (step === Step.Disconnect) socket.close();
    else if (step === Step.Send) socket.send(terminal.take_output());
    else break;
  }
  clearTimeout(timer);
  const deadline = terminal.deadline();
  if (deadline !== undefined) timer = setTimeout(run, Math.max(0, deadline - performance.now()));
  status.textContent = terminal.status();
  screen.textContent = terminal.screen();
}

screen.onkeydown = (event) => {
  if (event.key === "Enter") terminal.enter();
  else if (event.key.length === 1) terminal.text(event.key);
  else return;
  event.preventDefault();
  run();
};

run();
