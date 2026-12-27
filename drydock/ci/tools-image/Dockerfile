# drydock-agent and drydock-init as Buck2 built them for this platform, static
# (tools_image.py, which makes a context of the two). No OS, init, entrypoint or
# command: this image is a files-only tools layer. One COPY puts both tools in
# one layer; acceptance requires exactly one.
FROM scratch
COPY drydock-agent drydock-init /opt/drydock/
