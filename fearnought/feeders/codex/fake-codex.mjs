#!/usr/bin/env node
// A stand-in for the `codex` program, which the feeder's --spawn starts as
// `codex app-server --listen ws://127.0.0.1:PORT`: it serves the scripted
// app-server there, and says who it is and what else it was given.
import { script } from './fake-app-server.mjs';

const [command, flag, url, ...rest] = process.argv.slice(2);
if (command !== 'app-server' || flag !== '--listen') {
  process.stderr.write(`fake-codex: unexpected arguments ${process.argv.slice(2).join(' ')}\n`);
  process.exit(2);
}
process.stderr.write(`fake-codex ${process.pid} listening on ${url}\n`);
process.stderr.write(`fake-codex given ${JSON.stringify(rest)}\n`);
script(Number(new URL(url).port));
