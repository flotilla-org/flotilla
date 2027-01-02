# One platform's agent as hosts send it, packed, and its symbols (tools_image.py, which makes a
# context of the two). Tagged agent-<sha256 of the agent>, and never run.
FROM scratch
COPY drydock-agent drydock-agent.symbols /
