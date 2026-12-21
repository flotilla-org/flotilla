# One private Postgres per vessel: data and socket live under the vessel's /tmp,
# so they go with the vessel and are never shared with another. Crews and
# relaunches in the vessel share the server; it starts at the first launch.
# Unix socket only (no TCP port), trust auth: every client in the vessel is
# trusted. pg_ctl itself waits for readiness, up to the startup deadline below,
# and the launch fails loudly past it.
flotilla_pg_root=/tmp/flotilla-postgres
flotilla_pg_socket=$flotilla_pg_root/socket
mkdir -p "$flotilla_pg_socket"
(
    # Concurrent launches serialize here; the later one finds the server up.
    flock 9
    if ! pg_isready -q -h "$flotilla_pg_socket"; then
        if [ ! -s "$flotilla_pg_root/data/PG_VERSION" ]; then
            initdb -D "$flotilla_pg_root/data" -U postgres -A trust -E UTF8 --no-sync >/dev/null
        fi
        # The server's memory counts against the vessel's, so it stays small.
        if ! pg_ctl -D "$flotilla_pg_root/data" -w -t 30 -l "$flotilla_pg_root/log" \
            -o "-c listen_addresses= -c unix_socket_directories=$flotilla_pg_socket -c shared_buffers=32MB -c max_connections=30 -c fsync=off" \
            start >/dev/null; then
            cat "$flotilla_pg_root/log" >&2
            echo 'flotilla: Postgres did not start within 30s' >&2
            exit 1
        fi
    fi
) 9>"$flotilla_pg_root/lock"
DATABASE_URL="postgresql://postgres@/postgres?host=$flotilla_pg_socket"
export DATABASE_URL
unset flotilla_pg_root flotilla_pg_socket
