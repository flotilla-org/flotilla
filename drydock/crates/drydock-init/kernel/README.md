# drydock's guest kernel

The Firecracker and Hyper-V modules boot a kernel the operator builds, named
in the provider's settings by path and SHA-256 digest, with its `.config`
beside it (`vmlinux` and `vmlinux.config` for Firecracker, `bzImage` and
`bzImage.config` for Hyper-V). The module refuses a kernel whose digest
differs from the setting, or whose `.config` does not build in every option of
[`drydock.config`](drydock.config), and reports the kernel's release and digest
with each environment.

No published Firecracker CI kernel will do: none builds in `NF_TABLES_INET`,
`NF_TABLES_IPV6`, `NFT_REDIR` or `DUMMY`, which the agent's capture and the
init's route need, and the CI kernels carry no modules
([research note](https://github.com/flotilla-org/drydock/pull/401)).

Until a release pipeline builds it, build it once on the host, x86_64 only:

```sh
git clone --depth 1 --branch v6.18 https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git
curl -fsSLo base.config \
  https://raw.githubusercontent.com/firecracker-microvm/firecracker/main/resources/guest_configs/microvm-kernel-ci-x86_64-6.18.config
cd linux
cp ../base.config .config
scripts/kconfig/merge_config.sh -m .config /path/to/drydock/crates/drydock-init/kernel/drydock.config
make olddefconfig
make -j"$(nproc)" vmlinux
install -m 0644 vmlinux "$KERNELS/vmlinux"
install -m 0644 .config "$KERNELS/vmlinux.config"
sha256sum "$KERNELS/vmlinux"
```

Hyper-V boots the compressed image of the same tree (its `LinuxKernelDirect`
loader takes a bzImage), so for the Hyper-V module also run, in `linux`, and
copy both files to the Windows host:

```sh
make -j"$(nproc)" bzImage
install -m 0644 arch/x86/boot/bzImage "$KERNELS/bzImage"
install -m 0644 .config "$KERNELS/bzImage.config"
sha256sum "$KERNELS/bzImage"
```

The fragment's Hyper-V section (VMBus, its SCSI disks, Hyper-V sockets, the
integration services and the 8250 serial console) is part of what a
Firecracker kernel is checked against too, so a Firecracker kernel built
before that section was added must be built again. With both vsock
transports built in, Linux takes only the first to register, which is
virtio's; the Hyper-V module's kernel command line therefore carries
`initcall_blacklist=virtio_vsock_init`, so hv_sock registers instead.
The same kernel boots every Hyper-V VM, a vessel or the builder, from an initramfs
([`../builder/Dockerfile`](../builder/Dockerfile)), so the fragment requires
`BLK_DEV_INITRD`: a kernel whose `.config` lacks it is refused, naming it.

`merge_config.sh -m` does not report an option that `make olddefconfig` then
drops, as it does a child whose parent the base turns off. Check the result
before installing it; this prints each option of the fragment the `.config`
lacks, and prints nothing when the kernel will pass the module's check:

```sh
grep '^CONFIG_' /path/to/drydock/crates/drydock-init/kernel/drydock.config | grep -vxFf .config
```

The module's check of the installed `.config` is the authority. Put the digest
in the provider's settings beside the path.
