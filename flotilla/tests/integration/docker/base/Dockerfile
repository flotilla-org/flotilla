# The build context is flotilla/, which holds the binaries tests/integration/build-binaries.sh
# builds in target/integration.

FROM debian:trixie-slim AS runtime-base

RUN apt-get update && apt-get install -y --no-install-recommends \
    openssh-server \
    openssh-client \
    git \
    ca-certificates \
    libssl3t64 \
    gosu \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /run/sshd

# Disable password auth (pubkey is already the default)
RUN mkdir -p /etc/ssh/sshd_config.d \
    && echo "PasswordAuthentication no" > /etc/ssh/sshd_config.d/flotilla.conf

RUN useradd -m -s /bin/bash flotilla \
    && mkdir -p /home/flotilla/.ssh \
    && chmod 700 /home/flotilla/.ssh \
    && chown flotilla:flotilla /home/flotilla/.ssh

COPY tests/integration/docker/cleat-stub /usr/local/bin/cleat
COPY tests/integration/docker/entrypoint.sh /entrypoint.sh
COPY tests/integration/docker/refresh-authorized-keys.sh /refresh-authorized-keys.sh
RUN chmod +x /entrypoint.sh

EXPOSE 22
ENTRYPOINT ["/entrypoint.sh"]
CMD ["sleep", "infinity"]

FROM runtime-base
COPY target/integration/ /usr/local/bin/
