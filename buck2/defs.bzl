"""Settings the generated first-party BUCK files share."""

def incremental():
    """rustc's own incremental cache for first-party crates, as Cargo's dev
    profile uses. Such actions run locally only and are not cached remotely,
    so a remote-execution build turns it off: `-c flotilla.incremental=false`."""
    return read_config("flotilla", "incremental", "true") == "true"
