"""drydock's hand-written Buck targets; the generated BUCK calls `targets()`.

The TypeScript host (hosts/typescript), as drydock-ci.yml's `corepack pnpm
check` and `pack:companion` ran it, offline with pinned Node and pnpm
(toolchains/node/defs.bzl), and the OpenAPI 3.1 validation:

    //drydock:host-ts-build       src/generated (from openapi.json) and dist/,
                                  through tsc, which type-checks as it emits
    //drydock:host-ts-companion   the companion tarball scripts/package.mjs packs
    //drydock:host-ts-test        node --test over test/*.test.ts
    //drydock:host-ts-format      prettier --check
    //drydock:host-ts-conformance the main server's conformance test against
                                  the built host (scripts/conformance.mjs)
    //drydock:openapi-validate    openapi-spec-validator over openapi.json

The package scripts call `corepack pnpm`, which would download pnpm, so the
commands here are the scripts' own steps. `check:generated` is not repeated:
src/generated is untracked, so it compared generate's output with itself.
"""

load("@prelude//:rules.bzl", "genrule", "http_file")
load("@toolchains//node:defs.bzl", "pnpm_build", "pnpm_project", "pnpm_test")
load("@toolchains//wasip3:defs.bzl", "wasip3")
load("//buck2/script_test:defs.bzl", "script_test")
load("//drydock/hosts/typescript:pnpm-lock.bzl", "PACKAGES")

HOST = "hosts/typescript"

BUILT = {
    HOST + "/dist": ":host-ts-build[dist]",
    HOST + "/src/generated": ":host-ts-build[generated]",
}

# openapi-spec-validator 0.7.2 and the versions pip resolved for it on
# drydock-ci.yml's last green run on main. The compiled ones are pinned for
# CPython 3.12 to 3.14; each wheel's module has its own ABI tag in its file
# name, so they unpack side by side and the host's Python loads its own.
OPENAPI_WHEELS = [
    ("https://files.pythonhosted.org/packages/27/dd/b3fd642260cb17532f66cc1e8250f3507d1e580483e209dc1e9d13bd980d/openapi_spec_validator-0.7.2-py3-none-any.whl", "4bbdc0894ec85f1d1bea1d6d9c8b2c3c8d7ccaa13577ef40da9c006c9fd0eb60"),
    ("https://files.pythonhosted.org/packages/69/90/f63fb5873511e014207a475e2bb4e8b2e570d655b00ac19a9a0ca0a385ee/jsonschema-4.26.0-py3-none-any.whl", "d489f15263b8d200f8387e64b4c3a75f06629559fb73deb8fdfb525f2dab50ce"),
    ("https://files.pythonhosted.org/packages/cb/58/3485da8cb93d2f393bce453adeef16896751f14ba3e2024bc21dc9597646/jsonschema_path-0.3.4-py3-none-any.whl", "f502191fdc2b22050f9a81c9237be9d27145b9001c55842bece5e94e382e52f8"),
    ("https://files.pythonhosted.org/packages/21/c6/ad0fba32775ae749016829dace42ed80f4407b171da41313d1a3a5f102e4/openapi_schema_validator-0.6.3-py3-none-any.whl", "f3b9870f4e556b5a62a1c39da72a6b4b16f3ad9c73dc80084b1b11e74ba148a3"),
    ("https://files.pythonhosted.org/packages/64/b4/17d4b0b2a2dc85a6df63d1157e028ed19f90d4cd97c36717afef2bc2f395/attrs-26.1.0-py3-none-any.whl", "c647aa4a12dfbad9333ca4e71fe62ddc36f4e63b2d260a37a8b83d2f043ac309"),
    ("https://files.pythonhosted.org/packages/41/45/1a4ed80516f02155c51f51e8cedb3c1902296743db0bbc66608a0db2814f/jsonschema_specifications-2025.9.1-py3-none-any.whl", "98802fee3a11ee76ecaca44429fda8a41bff98b00a0f2838151b113f210cc6fe"),
    ("https://files.pythonhosted.org/packages/c1/b1/3baf80dc6d2b7bc27a95a67752d0208e410351e3feb4eb78de5f77454d8d/referencing-0.36.2-py3-none-any.whl", "e8699adbbf8b5c7de96d8ffa0eb5c158b3beafce084968e2ea8bb08c6794dcd0"),
    ("https://files.pythonhosted.org/packages/7d/eb/b6260b31b1a96386c0a880edebe26f89669098acea8e0318bff6adb378fd/pathable-0.4.4-py3-none-any.whl", "5ae9e94793b6ef5a4cbe0a7ce9dbbefc1eec38df253763fd0aeeacf2762dbbc2"),
    ("https://files.pythonhosted.org/packages/a0/f4/c67b0b3f1b9245e8d266f0f112c500d50e5b4e83cb6f3b71b6528104182a/requests-2.34.2-py3-none-any.whl", "2a0d60c172f83ac6ab31e4554906c0f3b3588d37b5cb939b1c061f4907e278e0"),
    ("https://files.pythonhosted.org/packages/7b/44/4e421b96b67b2daff264473f7465db72fbdf36a07e05494f50300cc7b0c6/rfc3339_validator-0.1.4-py2.py3-none-any.whl", "24f6ec1eda14ef823da9e36ec7113124b39c04d50a4d3d3a3c2859577e7791fa"),
    ("https://files.pythonhosted.org/packages/49/d3/b8441a820a491ddfc024b0b0cf0393375b75ea13866d9c66727e54c2fc80/typing_extensions-4.16.0-py3-none-any.whl", "481caa481374e813c1b176ada14e97f1f67a4539ce9cfeb3f350d78d6370c2e8"),
    ("https://files.pythonhosted.org/packages/30/a7/caf58945e4b58d65a2e1600a58874c054186ed409c4ea39de423a0862dcb/idna-3.22-py3-none-any.whl", "31a31af1332d71003834bba75d6ace36b5c68932a27e803d745d3fb0e78988e4"),
    ("https://files.pythonhosted.org/packages/2a/6c/4df62db7d535c9b55abf7dfc92f86f15234eb82f7f45ce9ffc2be9f70743/urllib3-2.8.1-py3-none-any.whl", "12e17a1ecf5a4b92c85b50e43c624b039033bf0ffadb98f77cd8e53fa57b0435"),
    ("https://files.pythonhosted.org/packages/6d/39/5eec3296860b94ac20bb8ed807725b88f6adfab3f343df592afd975f5f86/certifi-2026.11.20-py3-none-any.whl", "7422df25243767b9877031a2248cb14d09ddac9beee846f4cef3d5c9191d488f"),
    ("https://files.pythonhosted.org/packages/b7/ce/149a00dd41f10bc29e5921b496af8b574d8413afcd5e30dfa0ed46c2cc5e/six-1.17.0-py2.py3-none-any.whl", "4721f391ed90541fddacab5acf947aa0d3dc7d27b2e1e8eda2be8970586c3274"),
    ("https://files.pythonhosted.org/packages/d2/0d/07ab8eb9b7015274353eac2add4067bde1ab1b51912bbae505392905eedd/charset_normalizer-3.5.3-py3-none-any.whl", "96e268b0cbda016ac519513294fcd17032264085b600abaac58b93049477e132"),
    ("https://files.pythonhosted.org/packages/1d/6d/b26eb1e75395925b3a142ed351cbed2ec8212f5c9d937aee3df32c701baa/rpds_py-2026.9.1-cp312-cp312-manylinux_2_17_x86_64.manylinux2014_x86_64.whl", "addeda51556dac7c1a2f14cda62db8b621cd12afba3091d03a96c72932387eab"),
    ("https://files.pythonhosted.org/packages/a0/36/76fab39973ee11e7f9f357c55138197bb01c86f6502cb76487e3b4f42db0/rpds_py-2026.9.1-cp313-cp313-manylinux_2_17_x86_64.manylinux2014_x86_64.whl", "7868b85224291c6cb6759f9b5adb9745f486d226f62b16a614dd5a2a5ab2b35b"),
    ("https://files.pythonhosted.org/packages/22/9d/d08a1128ab199b2f0cf25bfeb0639bd05119fff4b7c47bec24ef9a8ec23f/rpds_py-2026.9.1-cp314-cp314-manylinux_2_17_x86_64.manylinux2014_x86_64.whl", "eac2f5dbafd585dfe31f86a23ebf0d3ba480a9d49ebc87947267b5608d4ea0cd"),
    ("https://files.pythonhosted.org/packages/7d/19/c5e5a2d2c88ac25c77644db5095792d487f087cad27b69ba1428cb8ae305/lazy_object_proxy-1.13.1-cp312-cp312-manylinux1_x86_64.manylinux_2_28_x86_64.manylinux_2_5_x86_64.whl", "15902b6d0f33a0bdd12624f8a77b2af1d31f02d2d480682a4b872b50b2486609"),
    ("https://files.pythonhosted.org/packages/74/a3/966b7ddf26ebea406a1e8e86ecb1d4cc20f223f1c7956c850bc93f2bbe22/lazy_object_proxy-1.13.1-cp313-cp313-manylinux1_x86_64.manylinux_2_28_x86_64.manylinux_2_5_x86_64.whl", "0b241b15d7f2ec871f2a4bbf491f6c1ee9bdbf8a79ca2595d33dc6d0b890f6f1"),
    ("https://files.pythonhosted.org/packages/03/3c/7c0c6f901608d581e08ecfdcc0389e3cca4b834f652503a3aab3b7fcd442/lazy_object_proxy-1.13.1-cp314-cp314-manylinux1_x86_64.manylinux_2_28_x86_64.manylinux_2_5_x86_64.whl", "1be78d145188571fb82ad87d4456d653dfe32bf18ea6a7e607bcea630f64b66a"),
    ("https://files.pythonhosted.org/packages/04/ab/fceba584a2f90d2a598200c932c94f1c2ce6f01290a0b0a4971097e46004/pyyaml-6.0.5-cp312-cp312-manylinux2014_x86_64.manylinux_2_17_x86_64.manylinux_2_28_x86_64.whl", "16aa9de7f6e3f71936a4bd131b00fe968a35c5964ae7a2af6395c69686860426"),
    ("https://files.pythonhosted.org/packages/6d/02/123fb71a562339d0d384f474ebd0020cf4abb4520716ba5e68b52aa69a43/pyyaml-6.0.5-cp313-cp313-manylinux2014_x86_64.manylinux_2_17_x86_64.manylinux_2_28_x86_64.whl", "7ff4001d34d9ff63ad938638843db68848258d6c7f5d3590b2fd95ace847002e"),
    ("https://files.pythonhosted.org/packages/6c/03/9f47ac82e023f7ef6f9372acb80e7213f8b3493769530bd09ec0dba1b2ac/pyyaml-6.0.5-cp314-cp314-manylinux2014_x86_64.manylinux_2_17_x86_64.manylinux_2_28_x86_64.whl", "33a42822785818bfb7622680a044ac602ff6552c4fd42b126d6ffeee0829e041"),
]

RELEASE = read_config("flotilla", "release", "") == "true"

def _wheel(url):
    return url.rpartition("/")[2]

# The programs that run where no C library is known to be: the agent, put into
# images we do not control, Alpine among them; a Firecracker guest's PID 1; the
# initramfs builder; and the probe that checks an agent in an image. For the host's CPU (toolchains/musl/BUCK).
# A release strips each of its symbols. The agent's are kept as drydock-agent-static-symbols: GDB and
# addr2line read a crash of the one with the other, whose build ID is the same (crates/drydock-agent/README.md).
STATIC_PROGRAMS = {
    "drydock-agent-static": ":drydock-agent-bin-drydock-agent",
    "drydock-init-static": ":drydock-init-bin-drydock-init",
    "drydock-builder-static": ":drydock-init-bin-drydock-builder",
    "tools-probe-static": ":drydock-agent-example-tools_probe",
}

def _packed(name, program):
    """`program` packed (rigging/crates/rigging-packed): one small file to send, which becomes
    the program, without its symbols, where it is first run."""
    genrule(
        name = name,
        out = name,
        cmd = "strip -o $TMP/program $(location {}) && $(exe //rigging:rigging-packed-bin-rigging-pack) $(location //rigging:rigging-unpacker) $TMP/program $OUT".format(program),
        executable = True,
        target_compatible_with = ["prelude//os:linux"],
        visibility = ["PUBLIC"],
    )

def targets():
    # The provider files drydock-host loads: `[cdylib]` of the same crates is the native form.
    wasip3(name = "drydock-part-reference-wasm", actual = ":drydock-part-reference[cdylib]")
    wasip3(name = "drydock-part-reference-second-wasm", actual = ":drydock-part-reference--second[cdylib]")  # for tests
    wasip3(name = "drydock-part-sprites-wasm", actual = ":drydock-part-sprites[cdylib]")
    for name, program in STATIC_PROGRAMS.items():
        native.configured_alias(
            name = name + "-linked",
            actual = program,
            platform = "toolchains//musl:" + ("arm64" if native.host_info().arch.is_aarch64 else "x86_64"),
            target_compatible_with = ["prelude//os:linux"],
        )
        # A debug build keeps its symbols where they are.
        genrule(
            name = name,
            out = name,
            cmd = ("strip -o $OUT $(location :{}-linked)" if RELEASE else "cp $(location :{}-linked) $OUT").format(name),
            executable = True,
            target_compatible_with = ["prelude//os:linux"],
            visibility = ["PUBLIC"],
        )
    genrule(
        name = "drydock-agent-static-symbols",
        out = "drydock-agent-static-symbols",
        cmd = "objcopy --only-keep-debug $(location :drydock-agent-static-linked) $OUT",
        target_compatible_with = ["prelude//os:linux"],
        visibility = ["PUBLIC"],
    )

    # The agent as hosts send it to vessels, and the same of the agent these tests build.
    _packed("drydock-agent-packed", ":drydock-agent-static")
    _packed("drydock-agent-packed-test", ":drydock-agent-bin-drydock-agent")

    # The tree files the host's commands read: its sources and openapi.json,
    # which scripts/generate.mjs reads from drydock/.
    HOST_SRCS = native.glob(
        [HOST + "/**"],
        exclude = [HOST + "/node_modules/**", HOST + "/dist/**", HOST + "/src/generated/**", HOST + "/*.tgz"],
    ) + [HOST + "/.gitignore", "openapi.json"]

    host = pnpm_project(
        name = "host-ts",
        dir = HOST,
        packages = PACKAGES,
        pnpm = "10.34.9",
    )

    # package.json's `build`: generate, then tsc, then the entry point made
    # executable.
    pnpm_build(
        name = "host-ts-build",
        project = host,
        srcs = HOST_SRCS,
        cwd = HOST,
        cmd = ["sh", "-c", "node scripts/generate.mjs && tsc && node scripts/executable.mjs"],
        outs = {
            HOST + "/dist/": "dist",
            HOST + "/src/generated/": "generated",
        },
        visibility = ["PUBLIC"],
    )

    pnpm_build(
        name = "host-ts-companion",
        project = host,
        srcs = HOST_SRCS,
        overlays = BUILT,
        cwd = HOST,
        cmd = ["node", "scripts/package.mjs"],
        outs = {HOST + "/flotilla-drydock-host-typescript-0.1.0.tgz": "flotilla-drydock-host-typescript-0.1.0.tgz"},
        visibility = ["PUBLIC"],
    )

    pnpm_test(
        name = "host-ts-test",
        project = host,
        srcs = HOST_SRCS,
        overlays = BUILT,
        cwd = HOST,
        cmd = ["node", "--test", "--test-timeout=10000", "test/*.test.ts"],
    )

    # prettier reads .gitignore, so it skips src/generated and dist.
    pnpm_test(
        name = "host-ts-format",
        project = host,
        srcs = HOST_SRCS,
        cwd = HOST,
        cmd = ["prettier", "--check", "src/**/*.ts", "scripts/*.mjs", "test/**/*.ts", "*.json", "README.md"],
    )

    pnpm_test(
        name = "host-ts-conformance",
        project = host,
        srcs = HOST_SRCS,
        overlays = BUILT,
        cwd = HOST,
        cmd = ["node", "scripts/conformance.mjs"],
        env = {"DRYDOCK_TYPESCRIPT_CONFORMANCE_TEST": "$(location :drydock-test-typescript)"},
    )

    for url, sha256 in OPENAPI_WHEELS:
        http_file(name = "wheel-" + _wheel(url), urls = [url], sha256 = sha256, out = _wheel(url))

    # Wheels are zip files; unpacked into one directory they are an import
    # path, with no pip and no index.
    genrule(
        name = "openapi-spec-validator",
        srcs = [":wheel-" + _wheel(url) for url, _ in OPENAPI_WHEELS],
        out = "site",
        cmd = "for w in $SRCS; do python3 -m zipfile -e $w $OUT || exit 1; done",
        target_compatible_with = ["prelude//os:linux"],
    )

    script_test(
        name = "openapi-validate",
        cmd = ["{python}", "-m", "openapi_spec_validator", "openapi.json"],
        srcs = ["openapi.json"],
        env = {"PYTHONPATH": "$(location :openapi-spec-validator)"},
        target_compatible_with = ["prelude//os:linux"],
    )
