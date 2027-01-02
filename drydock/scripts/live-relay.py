#!/usr/bin/env python3
"""Hold one relay to a vessel's agent open for hours, with light traffic.

    scripts/live-relay.py --socket DRYDOCKD_SOCKET PROVIDER ID [--hours 4] [--interval 30]

ID is a running environment that `drydock launch PROVIDER` made. It opens one
relay through drydockd and never another, and asks the agent `GET /hello` over
it at each interval, on one HTTP connection. It makes and deletes nothing.

It prints a line for each tenth of the run, then the count of answers and the
slowest. Exit status 0 means that the relay lasted and every answer came; else
it says when it ended and why.
"""
import argparse
import http.client
import socket
import sys
import time
import urllib.parse


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--socket", required=True, help="drydockd's API socket")
    parser.add_argument("provider")
    parser.add_argument("id")
    parser.add_argument("--hours", type=float, default=4)
    parser.add_argument("--interval", type=float, default=30, help="seconds between requests")
    args = parser.parse_args()

    relay = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    relay.settimeout(120)
    relay.connect(args.socket)
    provider, environment = (urllib.parse.quote(part, safe="") for part in (args.provider, args.id))
    relay.sendall(
        f"GET /v1/providers/{provider}/environments/{environment}/relay HTTP/1.1\r\n"
        "Host: drydock\r\nConnection: Upgrade\r\nUpgrade: drydock-relay\r\n\r\n".encode()
    )
    head = b""
    while not head.endswith(b"\r\n\r\n"):  # a byte at a time: what follows is the relay's
        byte = relay.recv(1)
        if not byte:
            sys.exit("drydockd closed the connection before it answered")
        head += byte
    if head.split()[1] != b"101":
        sys.exit(f"no relay: {head.decode(errors='replace').strip()}\n{relay.recv(4096).decode(errors='replace')}")

    agent = http.client.HTTPConnection("agent")
    agent.sock = relay
    agent.auto_open = False  # a relay that ends is the result, not a cue to dial again
    started, answers, slowest, reported = time.monotonic(), 0, 0.0, 0
    length = args.hours * 3600
    try:
        while True:
            asked = time.monotonic()
            agent.request("GET", "/hello")
            response = agent.getresponse()
            response.read()
            if response.status != 200:
                raise OSError(f"the agent answered {response.status}")
            if not answers:
                print("relay open, and the agent answers", flush=True)
            answers, slowest = answers + 1, max(slowest, time.monotonic() - asked)
            held = time.monotonic() - started
            if held >= length:
                break
            if held * 10 // length > reported:
                reported = held * 10 // length
                print(f"{held / 3600:.2f} h: {answers} answers", flush=True)
            time.sleep(min(args.interval, length - held))
    except (OSError, http.client.HTTPException) as error:
        held = time.monotonic() - started
        sys.exit(f"FAILED after {held / 3600:.3f} h and {answers} answers: {type(error).__name__}: {error}")
    print(f"passed: one relay for {held / 3600:.3f} h, {answers} answers, the slowest {slowest * 1000:.0f} ms")


main()
