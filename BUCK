# The tree's root files that first-party build scripts and the build id read.
export_file(name = "Cargo.lock", visibility = ["PUBLIC"])

export_file(name = "Cargo.toml", visibility = ["PUBLIC"])

# The workflow whose steps the staging lane's rehearsal runs (//flotilla:staging-lane-rehearsal).
export_file(name = ".github/workflows/buck2.yml", visibility = ["PUBLIC"])

# What //flotilla:fleet-candidate-workflow checks.
export_file(name = ".forgejo/workflows/fleet-candidates.yml", visibility = ["PUBLIC"])

# //flotilla:rust-pin compares the crew image with it.
export_file(name = "rust-toolchain.toml", visibility = ["PUBLIC"])
