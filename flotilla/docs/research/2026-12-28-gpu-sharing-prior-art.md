# Sharing one GPU between containers by memory accounting: prior art

2026-12-28

## Scope and how to read

This note collects prior art for a drydock design: one NVIDIA GPU lent to several crew containers, with drydockd counting each holder's stated VRAM against the card's total. The case is feta's RTX 4090, which has no MIG and no vGPU. It reaches containers through Docker CDI as `nvidia.com/gpu=0`, and the work draws with Vulkan, not CUDA.

The planned design:
- a provision request names a device and may give the VRAM it needs;
- drydockd sums the holders' asks against the card's total and refuses a request that does not fit;
- a request with no amount takes the whole card;
- this is accounting, not enforcement.

For each system the note records:
- the request shape;
- who does the counting;
- whether the limit is enforced or advisory;
- how the card's total memory is learned;
- what happens on overrun;
- whether graphics is covered as well as compute.

Only primary sources were used: project docs, KEPs, source code and NVIDIA's own documentation. Every source was read on 2026-12-28. Each fact carries a tag such as [K1], and each section ends with a list that maps tags to URLs. Repository links are pinned to the commit read. "Not stated" means the sources do not say. Inferences are marked **inference**.

## Answer

The planned design is the common pattern. The closest match is the NVIDIA DRA driver's consumable-capacity `memory` mode [N1]:
- a claim may ask for an amount of memory;
- the Kubernetes scheduler sums the asks against the capacity NVML reports;
- a claim that gives no amount takes the full memory, so nothing else that counts memory fits beside it;
- the driver's docs say it is "scheduling accounting, not runtime isolation".

Alibaba's gpushare extender [A1], KAI's default `NonMemoryEnforced` mode [KA1] and Volcano's old `volcano.sh/gpu-memory` [V2] are the same idea under older APIs. All three are advisory.

Every system that enforces a limit does it below the scheduler. Until this month, every one also covered CUDA only:
- MPS and its pinned-memory limit;
- HAMi-core's CUDA hooks;
- Run:ai and KAI fractions.

Three developments in the last few months change that:

1. **Driver-level per-cgroup VRAM limits (NVML r615, CUDA 13.4).** `nvmlDeviceSetMemoryLimits_v1` sets a soft and a hard limit "for the cgroup partition". NVML documents it "For all products", Linux only, root only, with no MIG [M1][M2].
   - NVIDIA's MPS v3 page says the feature "accounts for all device memory". It uses the kernel's `dmem` cgroup controller on Linux 6.14 or newer, or a driver-internal `misc` fallback [M3].
   - In the open kernel module source, the charge is taken when video memory is allocated, keyed by the allocating process's cgroup [O1]. **Inference:** that path is below every API, so Vulkan allocations are probably charged too. NVIDIA's docs only show CUDA errors and never mention graphics.
   - NVIDIA Container Toolkit 1.20.1 and later can apply these limits through a CDI hook driven by two environment variables [T1].
2. **HAMi-core now has a Vulkan layer.** Since 2026-12-03 it has a Vulkan implicit layer. The layer charges `vkAllocateMemory` against the same per-container budget as CUDA and returns `VK_ERROR_OUT_OF_DEVICE_MEMORY` when an allocation would not fit [H3][H4]. HAMi-core has no tags, and HAMi's last release came out before this code [H5].
3. **MIG with graphics.** MIG supports graphics only on `+gfx` profiles of RTX PRO 6000, 5000 and 4500 Blackwell and Thor. Those profiles support OpenGL and Vulkan [G2]. No GeForce card is on the MIG list [G1].

None of this contradicts accounting first. Two details of the plan need care:
- **What "the card's total" means.** NVML's total memory includes memory the driver reserves.
- **Docker.** The driver-level limit has to be set on the container's own leaf cgroup.

Both are covered under "Fit with drydock" below.

---

## Kubernetes DRA: structured parameters and consumable capacity (KEP-5075)

**Status.** DRA itself (structured parameters, KEP-4381) is GA. The docs say "Stable since Kubernetes v1.35", and the `DynamicResourceAllocation` gate is locked on [K3]. Consumable capacity is KEP-5075. Its `kep.yaml` lists alpha v1.34, beta v1.36 and stable v1.38, with the gate `DRAConsumableCapacity` [K2]. The docs page says "Stable since Kubernetes v1.38; enabled by default" [K4].

**How the device side is stated.** A driver sets `allowMultipleAllocations: true` on a device in its ResourceSlice. Each capacity has a `value` and an optional `requestPolicy`:
- a `default`;
- either `validValues` or `validRange` (`min`, `max`, `step`).

A device must allow multiple allocations before it can carry a request policy [K1][K4].

**How a request states capacity.** `spec.devices.requests[].exactly.capacity.requests` is a map from capacity name to quantity, for example `memory: 4Gi`. A `firstAvailable[]` entry can carry the same map [K4].

**Who counts.** The kube-scheduler's allocator counts. KEP-5075 says the available amount is the device's capacity less the aggregated allocation results of current claims, and that "The remaining amount will be used solely by the allocator and will not be reflected in the resource slice." Each request is rounded up to the nearest valid amount [K1].

The allocation result records `consumedCapacity` and a `shareID`, which "uniquely identifies an individual allocation share of the device" [K1][K4].

**No amount given.** The KEP lists what an unstated request consumes [K1]:
- "the device's full capacity";
- the policy's default, if the policy sets one;
- "none if the device usage is unlimited".

With no policy, "default is the full capacity value" [K1].

**Enforced or advisory.** Advisory at runtime. The KEP says resources shared through one request come "without any isolation guarantees among the pods that reference the same request" [K1]. The docs describe only the scheduler preventing allocations that exceed capacity [K4]. Runtime enforcement, if any, belongs to the driver.

**Overrun.** At scheduling time, "A Pod must stay in Pending state if it requests more than the remaining capacity" [K1]. Runtime overrun is not addressed.

**Graphics.** Not relevant at this layer. It is generic device accounting.

### NVIDIA DRA driver, consumable shares

The DRA driver for NVIDIA GPUs (now `kubernetes-sigs/dra-driver-nvidia-gpu`) puts KEP-5075 to work for GPU memory [N1]:
- It has an alpha `ConsumableShares` gate, off by default.
- A cluster-wide `consumableShares` mode selects `memory`, `unlimited` or a share count.
- In `memory` mode the request is `capacity.requests.memory: 4Gi`. Kubernetes "can allocate multiple claims to one GPU while their combined requested memory fits within the device's advertised memory capacity".
- "If `capacity.requests.memory` is omitted in memory mode, the claim consumes the full memory capacity and no other memory-consuming claim can be allocated to that device."
- Other capacities, such as SMs and copy engines, are pinned to a zero request because "SMs and engines are shared by every claim on the device, not reserved per claim".
- Limitation as written: "**Capacity is scheduling accounting, not runtime isolation.** A memory value reserves scheduler-visible capacity but does not limit a process's CUDA memory use."

In the source, the advertised memory capacity is `nvmlDeviceGetMemoryInfo().total`, rounded down to 1 MiB. The `memory`-mode policy is `default = max`, range 1 MiB to `max`, step 1 MiB [N2][N3]. MPS is rejected on shared claims [N1].

Sources:
- [K1] KEP-5075 README, https://github.com/kubernetes/enhancements/blob/f14d7a29aef265cbe175e3fc7108366015163004/keps/sig-scheduling/5075-dra-consumable-capacity/README.md (read 2026-12-28)
- [K2] KEP-5075 kep.yaml, https://github.com/kubernetes/enhancements/blob/f14d7a29aef265cbe175e3fc7108366015163004/keps/sig-scheduling/5075-dra-consumable-capacity/kep.yaml (read 2026-12-28)
- [K3] Kubernetes docs, Dynamic Resource Allocation, https://kubernetes.io/docs/concepts/scheduling-eviction/dynamic-resource-allocation/ (read 2026-12-28)
- [K4] Kubernetes docs, Device Capacity Sharing and Partitioning, https://kubernetes.io/docs/concepts/resource-management/dynamic-resource-allocation/capacity-sharing/ (read 2026-12-28)
- [N1] dra-driver-nvidia-gpu, Share GPUs with consumable capacity, https://github.com/kubernetes-sigs/dra-driver-nvidia-gpu/blob/a624b6ac73a97dfb4a2fc9fab2b5aa19967f3b7e/site/content/docs/guides/gpu-allocation/consumable-capacity.md (read 2026-12-28)
- [N2] dra-driver-nvidia-gpu `cmd/gpu-kubelet-plugin/consumable_shares.go`, https://github.com/kubernetes-sigs/dra-driver-nvidia-gpu/blob/a624b6ac73a97dfb4a2fc9fab2b5aa19967f3b7e/cmd/gpu-kubelet-plugin/consumable_shares.go (read 2026-12-28)
- [N3] dra-driver-nvidia-gpu `cmd/gpu-kubelet-plugin/nvlib.go` (`GetMemoryInfo`, line 713), https://github.com/kubernetes-sigs/dra-driver-nvidia-gpu/blob/a624b6ac73a97dfb4a2fc9fab2b5aa19967f3b7e/cmd/gpu-kubelet-plugin/nvlib.go (read 2026-12-28)

## NVIDIA k8s device plugin: time-slicing and MPS

**Request shape.** Whole `nvidia.com/gpu` units. The plugin config sets `sharing.timeSlicing.resources[].replicas` or `sharing.mps.resources[].replicas`, so one GPU is advertised as N units. `renameByDefault` advertises them as `nvidia.com/gpu.shared`. `failRequestsGreaterThanOne` rejects requests for more than one unit [D1]. Time-slicing and MPS are mutually exclusive, and one method applies to every GPU on the node [D1].

**Time-slicing.**
- Who counts: kubelet counts replicas. Memory is not counted at all.
- Enforcement: none. "nothing special is done to isolate workloads that are granted replicas from the same underlying GPU, and each workload has access to the GPU memory and runs in the same fault-domain as of all the others (meaning if one workload crashes, they all do)" [D1].
- Coverage: the README calls it "CUDA time-slicing" [D1]. **Inference:** it changes nothing in the driver, so a Vulkan process sharing the card is simply another context on the GPU.

**MPS.**
- Memory per client is "limited to an equal fraction of the total device memory". The control daemon "also limits the amount of compute capacity that can be consumed by a client" [D1].
- MPS support "is considered experimental" as of v0.15.0, and it is not supported on MIG devices [D1].

**What MPS itself limits.** From NVIDIA's MPS documentation [P1][P2]:
- `CUDA_MPS_ACTIVE_THREAD_PERCENTAGE`: "On Volta GPUs, this environment variable sets the portion of the available threads that can be used by the client contexts."
- `CUDA_MPS_PINNED_DEVICE_MEM_LIMIT`: "limits the amount of GPU memory that is allocatable by CUDA APIs by the client process". Per device it is written `0=1G,1=512MB`. A client value only tightens the daemon's limit.
- Overrun: "If a client attempts to allocate memory beyond the preset limit, the cuda memory allocation calls will return out of memory error." The limit also counts "CUDA internal device allocations" [P2].

**Graphics under MPS.** The MPS docs speak only of CUDA clients and CUDA contexts. Graphics, OpenGL and Vulkan are not mentioned [P1][P2]. **Inference:** a Vulkan process never becomes an MPS client, so MPS limits do not apply to it. For observation, note this line: "All MPS client behavior will be attributed to the MPS server process by system monitoring and accounting tools (for example, `nvidia-smi`, NVML API)" [P2].

**Total memory.** The plugin does not count memory. GPU Feature Discovery, in the same repository, publishes the label `nvidia.com/gpu.memory`, "Memory of the GPU in mebibytes (MiB)" [D2].

Sources:
- [D1] NVIDIA/k8s-device-plugin README, "Shared Access to GPUs", https://github.com/NVIDIA/k8s-device-plugin/blob/c1969123a5d3b48578b2f624871eed5b0a2273a3/README.md (read 2026-12-28)
- [D2] NVIDIA/k8s-device-plugin, GPU Feature Discovery labels, https://github.com/NVIDIA/k8s-device-plugin/blob/c1969123a5d3b48578b2f624871eed5b0a2273a3/docs/gpu-feature-discovery/README.md (read 2026-12-28)
- [P1] NVIDIA MPS, Appendix: Environment Variables, https://docs.nvidia.com/deploy/mps/appendix-environment-variables.html (read 2026-12-28)
- [P2] NVIDIA MPS, When to Use MPS (Limitations; Memory Protection; MPS Device Memory Limit), https://docs.nvidia.com/deploy/mps/when-to-use-mps.html (read 2026-12-28)

## NVIDIA driver per-cgroup memory limits (NVML r615, CUDA 13.4)

This section is not in the brief, but it changes the picture.

**API.** The NVML r615 change log says it "Added `nvmlDeviceSetMemoryLimits_v1()` to set device memory limits in a cgroup partition", added the matching getter, and "Modified `nvmlDeviceGetMemoryInfo_v2()` to account for cgroup memory partitions when called within the partition" [M2]. The reference [M1] gives:
- Set: "The limits will indicate the amount of memory that can be allocated for the device for use of an application in that cgroup. For all products. For Linux only. Requires root/admin permissions. Note MIG handles are not supported." `NVML_ERROR_INVALID_ARGUMENT` is returned when "a limit exceeds total device memory".
- Get: returns the limits "as well as the current memory used against the limits". It is not privileged.

**Mechanism.** From NVIDIA's MPS v3 memory partitioning page [M3]:
- "Unlike the older userspace memory limits, this feature accounts for all device memory and integrates with the Linux kernel cgroup controllers."
- Requirements: cgroup v2, CUDA 13.4 or newer, a non-MIG device.
- Two backends are chosen at driver load:
  - `dmem` "when the kernel (6.14 or newer) has the DMEM cgroup controller present";
  - `misc`, where "the driver does its own per-cgroup accounting internally".
- Hard limit (`dmem.max`): "an allocation that would exceed it fails with an out-of-memory error".
- Soft limit (`dmem.min`): only makes the process "an eviction candidate". Eviction is done by MPS.
- `cuMemGetInfo` and `nvmlDeviceGetMemoryInfo_v2` report the limit inside the partition.
- Docker: "setting the limit on the Docker root or pod slice might not reach the container, since a new leaf cgroup is created for the container with `+dmem` enabled ... apply the limit on that leaf."
- "Use the misc fallback (most reliable today)" for shared-root deployments.
- `nvidia-smi memory-limits --set -n <cgroup> --soft-limit <MiB> --hard-limit <MiB> -i <idx>` is the command form.

**Does it need MPS?** The hard limit does not. NVML applies it "through the driver" [M3]. HAMi's `operatingmode: cgroup` uses it with `computeMode: time-slicing`, "which starts no MPS server". HAMi documents that mode as needing "NVIDIA driver r620 or newer" [H6]. MPS is needed only for soft-limit eviction.

**Does it cover Vulkan?** NVIDIA's docs do not say. Their examples are all CUDA error codes. In the open GPU kernel module (tag 621.73.07), the video-memory allocation path calls `memacctTryCharge(pRmClient, pGpu->gpuId, pAllocData->size, ...)` unless MIG is on. The cgroup comes from the resource-manager client's process (`osClientGroupID(pRmClient->ProcID, ...)`) [O1][O2]. Per the source history, `memacct.c` first appears in 610.43.02 [O1].

**Inference:** Vulkan on Linux allocates VRAM through the same resource manager, so its allocations are probably charged and limited the same way. That needs a test on the card.

**Container toolkit.** `nvidia-cdi-hook apply-cuda-memory-limits` was added in 2026-09 and first shipped in v1.20.1 [T1][T2]. It works like this:
- It reads `NVIDIA_GPU_MEMORY_REQUEST` and `NVIDIA_GPU_MEMORY_LIMIT` (MiB) from the container spec.
- It requires cgroup v2.
- It resolves the container's cgroup from its PID and calls `SetMemoryLimits_v1(cgroupPath, request, limit)` for each GPU UUID.
- If only a limit is given, request equals limit. If only a request is given, the limit is "max".
- It runs as a `createRuntime` hook on the CDI device.

HAMi checks that the published CDI spec carries this hook, and says it needs Toolkit 1.20.1 or later and UUID device IDs [H7]. NVIDIA's blog presents the same feature as CUDA 13.4's "memory boundary that is transparent to the application", used by KAI's NvFractions [B1].

**Observation.** The kernel's `dmem` controller exposes `dmem.current` and `dmem.peak` per cgroup and per region (for example `drm/0000:03:00.0/vram0`), plus `dmem.capacity` at the root [L1]. A limit of `max` only counts.

Sources:
- [M1] NVML API Reference, Device Queries and Device Commands (`nvmlDeviceSetMemoryLimits_v1`, `nvmlDeviceGetMemoryLimits_v1`), https://docs.nvidia.com/deploy/nvml-api/api/group__nvmlDeviceQueries.html (read 2026-12-28)
- [M2] NVML API Reference, Change Log (changes between v610 and v615), https://docs.nvidia.com/deploy/nvml-api/620/change-log.html (read 2026-12-28)
- [M3] NVIDIA MPS, MPS v3 Memory Partitioning (last updated 2026-11-11), https://docs.nvidia.com/deploy/mps/mpsv3-memory-partitioning.html (read 2026-12-28)
- [O1] NVIDIA open-gpu-kernel-modules `src/nvidia/src/kernel/mem_mgr/memacct.c` at 621.73.07, https://github.com/NVIDIA/open-gpu-kernel-modules/blob/621.73.07/src/nvidia/src/kernel/mem_mgr/memacct.c (read 2026-12-28)
- [O2] NVIDIA open-gpu-kernel-modules `src/nvidia/src/kernel/mem_mgr/video_mem.c` (line 629), https://github.com/NVIDIA/open-gpu-kernel-modules/blob/621.73.07/src/nvidia/src/kernel/mem_mgr/video_mem.c (read 2026-12-28)
- [T1] nvidia-container-toolkit `cmd/nvidia-cdi-hook/apply-cuda-memory-limits/apply-cuda-memory-limits.go`, https://github.com/NVIDIA/nvidia-container-toolkit/blob/ff29e97a55e63ee3a8ac2775ef43ad0e7147f90b/cmd/nvidia-cdi-hook/apply-cuda-memory-limits/apply-cuda-memory-limits.go (read 2026-12-28)
- [T2] nvidia-container-toolkit releases (v1.20.1, 2026-09-19), https://github.com/NVIDIA/nvidia-container-toolkit/releases (read 2026-12-28)
- [B1] NVIDIA Technical Blog, "Memory-Enforced GPU Sharing in Kubernetes with NVIDIA CUDA 13.4" (2026-10-27), https://developer.nvidia.com/blog/memory-enforced-gpu-sharing-in-kubernetes-with-nvidia-cuda-13-4/ (read 2026-12-28)
- [L1] Linux `Documentation/admin-guide/cgroup-v2.rst`, DMEM section, https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/Documentation/admin-guide/cgroup-v2.rst (read 2026-12-28)

## NVIDIA KAI scheduler and Run:ai GPU fractions

**Request shape.** Pod annotations [KA1]:
- `gpu-fraction: "0.5"`, a portion of one GPU's memory;
- `gpu-memory: "4096"`, in MiB;
- in NvFractions mode, per-container `nvidia.com/container.<c>.gpu-memory.request` and `.limit`, as Kubernetes quantities;
- optional `gpu-fraction-num-devices` and `gpu-fraction-container-name`.

Pods must use `schedulerName: kai-scheduler` and a KAI queue. A fraction cannot be combined with a whole `nvidia.com/gpu` [KA1].

**Who counts.** The KAI scheduler. "In `NonMemoryEnforced` mode, KAI uses this value for scheduling only" [KA1]. KAI also creates reservation pods in `kai-resource-reservation` [KA1].

**Enforced or advisory.** It depends on the cluster mode [KA1]:

| Mode | Enforcement |
| --- | --- |
| `NonMemoryEnforced` (default) | "Not enforced by KAI. Containers may see and use more GPU memory than requested." |
| `HamiCore` | "Enforced through HAMi-core" (CUDA memory isolation). |
| `NvFractions` | "Enforced by the NvFractions runtime path when CDI/NRI is configured". This is the CUDA 13.4 per-cgroup limit [B1][KA2]. The request is the guaranteed scheduling amount, and the workload may use memory up to its limit "while that capacity is available". |

**Total memory.** KAI reads the node label `nvidia.com/gpu.memory`, in MiB. If the label is missing it uses `DefaultGpuMemory = 100` so that fraction arithmetic still works, and marks the node's GPU memory as not synced [KA3].

**Overrun.** In `NonMemoryEnforced` the container can use more. The other modes rely on the enforcer: HAMi-core returns CUDA out-of-memory, and the cgroup limit fails the allocation [M3]. The KAI docs do not describe overrun.

**Graphics.** The KAI docs do not mention it [KA1].

**Run:ai.** The same annotations (`gpu-fraction`, `gpu-memory` in MiB, `gpu-fraction-num-devices`, `gpu-fraction-container-name`) [R1]:
- "NVIDIA Run:ai's GPU fractions logic enforces the requested memory size". It runs locally on each worker node.
- Fractions control "the memory split ... but not the compute". Compute is shared by time-slicing by default.
- The page does not say how memory is enforced, what happens on overrun, or whether graphics is covered. Fractions and MIG cannot be used on the same node.

Sources:
- [KA1] kai-scheduler/KAI-Scheduler `docs/gpu-sharing/README.md`, https://github.com/kai-scheduler/KAI-Scheduler/blob/26be3f5342ff6a7e1cc24fc8ec964519b09edbf2/docs/gpu-sharing/README.md (read 2026-12-28)
- [KA2] kai-scheduler/KAI-Scheduler `docs/gpu-sharing/nv-fraction/README.md`, https://github.com/kai-scheduler/KAI-Scheduler/blob/26be3f5342ff6a7e1cc24fc8ec964519b09edbf2/docs/gpu-sharing/nv-fraction/README.md (read 2026-12-28)
- [KA3] kai-scheduler/KAI-Scheduler `pkg/scheduler/api/node_info/node_info.go` (lines 51-52, 743-758), https://github.com/kai-scheduler/KAI-Scheduler/blob/26be3f5342ff6a7e1cc24fc8ec964519b09edbf2/pkg/scheduler/api/node_info/node_info.go (read 2026-12-28)
- [R1] NVIDIA Run:ai docs, GPU Fractions (self-hosted), https://run-ai-docs.nvidia.com/self-hosted/platform-management/runai-scheduler/resource-optimization/fractions (read 2026-12-28)

## Alibaba gpushare-scheduler-extender

The last commit is from 2023-03-16. The repository is not archived [A0].

**Request shape.** The extended resource `aliyun.com/gpu-mem` in container limits. The user guide's example is in GiB [A2]. The design calls it `gpu-mem` "in MiB" and adds `gpu-count` for the number of devices [A1].

**Who counts.** A scheduler extender. It filters for a single device with enough free `gpu-mem` and binds by binpack. It records `ALIYUN_GPU_ID`, `ALIYUN_COM_GPU_MEM_POD`, `ALIYUN_COM_GPU_MEM_ASSUME_TIME` and `ALIYUN_COM_GPU_MEM_ASSIGNED` as pod annotations [A1].

**Enforced or advisory.** Advisory, by design.
- Non-goals: "Isolation of this shared resource" and "Oversubscription" [A1].
- The user guide: "only a scheduling mechanism that guarantees that devices can not be 'oversubscribed' (at the scheduling level), but cannot in any measure enforce that at the runtime level. For now, you have to take care of isolation by yourself" [A2].
- The container is told its share through `ALIYUN_COM_GPU_MEM_DEV` (the device total) and `ALIYUN_COM_GPU_MEM_CONTAINER` (its share), so that the application can limit itself, for example with TensorFlow's `per_process_gpu_memory_fraction` [A2].

**Total memory.** The device plugin "uses the nvml library to query the number of GPU devices and the GPU memory of devices" and reports quantity times memory to the kubelet [A1].

**Overrun.** Nothing stops it.

**Graphics.** Not mentioned. The design assumes inference work [A1].

Sources:
- [A0] AliyunContainerService/gpushare-scheduler-extender, https://github.com/AliyunContainerService/gpushare-scheduler-extender/tree/c0b61411cddabd1b19500878ab355afeeae5589e (read 2026-12-28)
- [A1] `docs/designs/designs.md`, https://github.com/AliyunContainerService/gpushare-scheduler-extender/blob/c0b61411cddabd1b19500878ab355afeeae5589e/docs/designs/designs.md (read 2026-12-28)
- [A2] `docs/userguide.md`, https://github.com/AliyunContainerService/gpushare-scheduler-extender/blob/c0b61411cddabd1b19500878ab355afeeae5589e/docs/userguide.md (read 2026-12-28)

## HAMi

HAMi is a CNCF Incubating project. Its latest release is v2.11.1, published 2026-12-01 [H5].

**Request shape.** Extended resources per container [H6]:
- `nvidia.com/gpu`, a count of virtual GPU slots;
- `nvidia.com/gpumem` in MiB (times `memoryFactor`) or `nvidia.com/gpumem-percentage`;
- `nvidia.com/gpucores` as a percentage.

`devices.nvidia.defaultMemory: 0` "assigns the whole memory of the GPU" when no memory is asked for, which is the same default as drydock's plan [H6]. `deviceMemoryScaling` above 1 allows oversubscription and sets `CUDA_OVERSUBSCRIBE=true` [H6].

**Who counts.** HAMi's scheduler extender. It reads device specs, including `devmem` in MiB, from the node annotation `hami.io/node-nvidia-register`, which its device plugin writes [H1].

**Enforced, by default through CUDA interception.** HAMi-core (`libvgpu.so`) is injected through `/etc/ld.so.preload`. It "overrides `dlsym` to hijack the specific NVIDIA library functions listed in its hook table". The docs call this "soft isolation" [H1]. HAMi-core "hijacks the API calls between the CUDA runtime (`libcudart.so`) and the CUDA driver (`libcuda.so`)" and also hooks NVML so that `nvidia-smi` shows the limited view [H2]. Overrun: the allocation "directly returns `CUDA_ERROR_OUT_OF_MEMORY`" [H1].

**Vulkan: new, unreleased.** HAMi-core's tree now has `src/vulkan/` and an implicit layer manifest [H3][H4]:
- The manifest names the layer `VK_LAYER_HAMI_vgpu` (`libvgpu_vk.so`). It is enabled by `HAMI_VULKAN_ENABLE=1`.
- `hami_vkAllocateMemory` charges each device-local allocation against the same per-device budget that CUDA's `cuMemAlloc` uses, through `hami_core_reserve_memory`. If the reserve is rejected it returns `VK_ERROR_OUT_OF_DEVICE_MEMORY`. If the GPU cannot yet be resolved, it fails the allocation rather than leave it uncharged.
- It tracks memory exported as fds (`OPAQUE_FD`, `DMA_BUF`) so that a charge is released only when the last holder goes.
- `vkGetPhysicalDeviceMemoryProperties` heap sizes are clamped to the limit. `VK_EXT_memory_budget` reports "the limit minus what the pod's other processes already use".

The first Vulkan commit is dated 2026-12-03, and fixes continued to 2026-12-24 [H4]. HAMi-core has no tags. A GitHub code search run on 2026-12-28 found `HAMI_VULKAN_ENABLE` only in HAMi-core, not in the HAMi device plugin. **Inference:** the layer is not wired into a HAMi release yet.

**Driver cgroup mode.** HAMi's `operatingmode: cgroup` "applies a hard GPU memory limit through CDI, never mounts libvgpu, and requires NVIDIA driver r620 or newer and exclusively CDI strategies". With `computeMode: time-slicing`, "`nvidia.com/gpucores` is not enforced" [H6]. This is the NVML per-cgroup limit described above [H7].

Sources:
- [H1] HAMi docs, GPU virtualization, https://project-hami.io/docs/next/core-concepts/gpu-virtualization (read 2026-12-28)
- [H2] Project-HAMi/HAMi-core README, https://github.com/Project-HAMi/HAMi-core/blob/46309c8af8a784389d243ee87526f31aea6479b1/README.md (read 2026-12-28)
- [H3] HAMi-core `etc/vulkan/implicit_layer.d/hami.json` and `src/vulkan/hooks_alloc.c`, `hooks_memory.c`, `budget.c`, https://github.com/Project-HAMi/HAMi-core/tree/46309c8af8a784389d243ee87526f31aea6479b1/src/vulkan (read 2026-12-28)
- [H4] HAMi-core commit history for `src/vulkan`, https://github.com/Project-HAMi/HAMi-core/commits/46309c8af8a784389d243ee87526f31aea6479b1/src/vulkan (read 2026-12-28)
- [H5] HAMi releases (v2.11.1, 2026-12-01) and HAMi-core tags (none), https://github.com/Project-HAMi/HAMi/releases and https://github.com/Project-HAMi/HAMi-core/tags (read 2026-12-28)
- [H6] HAMi chart values reference, `charts/hami/README.md`, https://github.com/Project-HAMi/HAMi/blob/1058afd4db8069906086582032d174f1cc7b9e6d/charts/hami/README.md (read 2026-12-28)
- [H7] HAMi `pkg/device-plugin/nvidiadevice/nvinternal/cdi/memory_limits.go`, https://github.com/Project-HAMi/HAMi/blob/1058afd4db8069906086582032d174f1cc7b9e6d/pkg/device-plugin/nvidiadevice/nvinternal/cdi/memory_limits.go (read 2026-12-28)

## Volcano

**Old GPU sharing (deprecated).** "GPU sharing is deprecated in volcano v1.9". Volcano recommends its vGPU feature, which HAMi provides [V1].
- Request: `volcano.sh/gpu-memory: 1024` (MB). The node also advertises `volcano.sh/gpu-number` [V1].
- The volcano device plugin calls this "Running GPU Sharing Jobs (Without memory isolation)" and describes its purpose as "soft isolation of GPU card" [V2].
- Who counts: Volcano's `deviceshare` plugin (`deviceshare.GPUSharingEnable`) [V1]. Advisory.

**Volcano vGPU.** Two modes are chosen per node [V3]:
- `hami-core`, which "Leverages VCUDA, a CUDA API hijacking technique to enforce GPU core and memory usage limits". The request is `volcano.sh/vgpu-number`, `volcano.sh/vgpu-memory` (MB) and `volcano.sh/vgpu-cores` (percent).
- dynamic MIG, where a request is rounded up to the best-fitting MIG slice.

Counting is done by the `deviceshare` plugin with `deviceshare.VGPUEnable`. Enforcement and graphics coverage are those of HAMi-core: CUDA in released code, with Vulkan pending as above.

Sources:
- [V1] volcano-sh/volcano `docs/user-guide/how_to_use_gpu_sharing.md`, https://github.com/volcano-sh/volcano/blob/709d14d1a46b762d6f5efe6d82e9778b8725ef2a/docs/user-guide/how_to_use_gpu_sharing.md (read 2026-12-28)
- [V2] volcano-sh/devices README, https://github.com/volcano-sh/devices/blob/95b591b6787c7ae97fb340a6d7832ffcc3d29083/README.md (read 2026-12-28)
- [V3] volcano-sh/volcano `docs/user-guide/how_to_use_volcano_vgpu.md`, https://github.com/volcano-sh/volcano/blob/709d14d1a46b762d6f5efe6d82e9778b8725ef2a/docs/user-guide/how_to_use_volcano_vgpu.md (read 2026-12-28)

## Nomad device plugins

**Request shape.** `device "nvidia/gpu" { count = N; constraint { ... } }`. `count` is "the number of instances of the given device that are required". A constraint such as `${device.attr.memory} >= 2 GiB` filters which devices are eligible. It does not consume memory [NO1].

**Who counts.** The Nomad scheduler counts instances. `DeviceAccounter.AddReserved` "marks the device instances in the passed device reservation as used and returns if there is a collision", meaning an instance used twice [NO3]. Instances are exclusive. Nomad has no fractional or memory-based sharing.

**Total memory.** The NVIDIA plugin fingerprints through NVML. Its attributes include memory (MiB), power, BAR1 and clocks. With MIG on, it "fingerprints all instances as individual GPUs" [NO2][NO4]. Graphics coverage is not applicable: Nomad passes the whole device through.

Sources:
- [NO1] Nomad docs, `device` block, https://developer.hashicorp.com/nomad/docs/job-specification/device (read 2026-12-28)
- [NO2] Nomad docs, NVIDIA device plugin, https://developer.hashicorp.com/nomad/plugins/devices/nvidia (read 2026-12-28)
- [NO3] hashicorp/nomad `nomad/structs/devices.go`, https://github.com/hashicorp/nomad/blob/d7d6b9c2844222284be750cc647d8c363498c5b4/nomad/structs/devices.go (read 2026-12-28)
- [NO4] hashicorp/nomad-device-nvidia README, https://github.com/hashicorp/nomad-device-nvidia/blob/8fcbd402fad5a4ce49ab86d4e66c1ca20720b0df/README.md (read 2026-12-28)

## MIG

**Which cards.** NVIDIA's supported list (last updated 2026-11-04) [G1]:

| Family | Cards |
| --- | --- |
| Blackwell | GB300 (DGX Station), B300, GB200, B200, RTX PRO 6000 Blackwell (Server, Workstation and Max-Q Workstation, up to 4 instances), RTX PRO 5000 Blackwell (2), RTX PRO 4500 Blackwell (2), Thor iGPU |
| Hopper | H100, H200, H20, GH200 |
| Ampere | A100, A30 |

No GeForce card is on the list. No consumer card has MIG.

**Graphics in MIG.**
- "No graphics APIs are supported, except on `+gfx` profiles of RTX PRO 6000 Blackwell (all editions), RTX PRO 5000 Blackwell, RTX PRO 4500 Blackwell, and Thor iGPU (technology preview). ... On `+gfx` profiles: OpenGL and Vulkan are supported, including headless use through EGL." MIG instances have no display output [G2].
- NVIDIA calls this "Universal MIG". `+gfx` profiles are "new in the GB20X architecture" [G3]. The RTX PRO 6000 profiles are `1g.24gb+gfx` (up to 4), `2g.48gb+gfx` (up to 2) and `4g.96gb+gfx` [G3].
- MIG is hardware partitioning. Memory, SMs and engines are fixed per instance and enforced in hardware. Overrun is an out-of-memory error inside the instance.
- MIG cannot be combined with the per-cgroup limits above [M1][M3].

Sources:
- [G1] NVIDIA MIG User Guide, Supported GPUs, https://docs.nvidia.com/datacenter/tesla/mig-user-guide/supported-gpus.html (read 2026-12-28)
- [G2] NVIDIA MIG User Guide, Deployment Considerations, "Application Considerations", https://docs.nvidia.com/datacenter/tesla/mig-user-guide/deployment-considerations.html (read 2026-12-28)
- [G3] NVIDIA MIG User Guide, Supported MIG Profiles, https://docs.nvidia.com/datacenter/tesla/mig-user-guide/supported-mig-profiles.html (read 2026-12-28)

## Measuring a container's actual VRAM use

This section covers ways drydockd could observe use later, without enforcing anything.

**NVML per-process lists** [M1][M4]:
- `nvmlDeviceGetComputeRunningProcesses_v3` returns "only ... compute running processes (e.g. CUDA application which have active context). Any graphics applications (e.g. using OpenGL, DirectX) won't be listed by this function."
- `nvmlDeviceGetGraphicsRunningProcesses_v3` returns "only ... graphics based processes (eg. applications using OpenGL, DirectX)".
- For both, "The usedGpuMemory field returned is all of the memory used by the application."
- `nvmlProcessInfo_t` carries `pid` and `usedGpuMemory`.
- Vulkan is not named in either description. **Inference:** a Vulkan process should appear in the graphics list. This is unverified.

**NVML accounting** [M5]:
- `nvmlDeviceSetAccountingMode` needs root and is lost when the driver unloads; persistence mode is advised.
- `nvmlDeviceGetAccountingPids` and `nvmlDeviceGetAccountingStats(pid)` give per-process stats, including `maxMemoryUsage` ("Maximum total memory in bytes that was ever allocated by the process"). They work during the process's life and after it ends.
- "Only compute and graphics applications stats can be queried."
- Stats sit in a circular buffer. "In case of pid collision stats of only the latest process (that terminated last) will be reported."
- Accounting is disabled on MIG.

**PID to container.** "`/proc/$PID/cgroup` lists a process's cgroup membership" [L1]. drydockd runs on the host, so it can map an NVML PID to a container's cgroup and from there to its holder. **Inference:** this relies on NVML returning host-namespace PIDs when called on the host, which NVML's docs do not state. Under MPS, the server process is reported instead of the client [P2].

**Per-cgroup totals with no per-process work.** With the r615+ driver, `nvmlDeviceGetMemoryLimits_v1` on a container's cgroup returns "the current memory used against the limits". It is not privileged [M1][M3]. On a 6.14+ kernel, the cgroup's own `dmem.current` and `dmem.peak` hold the same figure [L1]. If Vulkan allocations are charged, as the kernel-module source suggests [O2], this is one read per holder and needs no limit set. It is the observation source that best fits a cgroup-per-container runtime.

---

## Comparison

| System | Request shape | Who counts | Enforced? | Card total from | Overrun | Graphics/Vulkan |
| --- | --- | --- | --- | --- | --- | --- |
| K8s DRA consumable capacity (KEP-5075, stable 1.38) | `capacity.requests.<name>: <qty>`; no amount means policy default or full capacity | kube-scheduler allocator | No: "without any isolation guarantees" | Driver's ResourceSlice `capacity.value` | Pod stays Pending; runtime not addressed | n/a (generic) |
| NVIDIA DRA driver, `consumableShares=memory` (alpha) | `capacity.requests.memory: 4Gi`; omitted means full memory | kube-scheduler | No: "scheduling accounting, not runtime isolation" | NVML `GetMemoryInfo().total` | Nothing stops it | Not limited |
| k8s-device-plugin time-slicing | N replicas of `nvidia.com/gpu` | kubelet (units only) | No | Not counted (GFD label `nvidia.com/gpu.memory`) | Shared fault domain | Not limited (README says "CUDA time-slicing") |
| k8s-device-plugin MPS (experimental) | N replicas; equal memory fraction each | kubelet plus MPS daemon | Yes, CUDA allocations | Device total split equally | CUDA out of memory | No (CUDA clients only) |
| NVML per-cgroup limits (r615, CUDA 13.4; toolkit 1.20.1 hook) | `NVIDIA_GPU_MEMORY_REQUEST` / `_LIMIT` (MiB) or NVML/`nvidia-smi memory-limits` | Kernel `dmem` or driver `misc` | Yes, hard limit at allocation | NVML; limit must not exceed total | Allocation fails (CUDA OOM); soft limit only marks for MPS eviction | Docs: "all device memory", CUDA examples only; source suggests yes (inference) |
| KAI `NonMemoryEnforced` (default) | `gpu-fraction` / `gpu-memory` annotations | KAI scheduler | No | Node label `nvidia.com/gpu.memory` (default 100) | Uses more | Not mentioned |
| KAI `NvFractions` | Per-container `gpu-memory.request` / `.limit` | KAI scheduler | Yes, via CUDA 13.4 cgroup limit | Same label | Allocation fails | As NVML per-cgroup row |
| Run:ai fractions | `gpu-fraction` / `gpu-memory` | Run:ai scheduler | Yes ("enforces the requested memory size"), mechanism not stated | Not stated | Not stated | Not stated |
| Alibaba gpushare | `aliyun.com/gpu-mem` | Scheduler extender plus annotations | No (non-goal); env vars tell the app its share | NVML via device plugin | Nothing stops it | Not addressed |
| HAMi (released) | `nvidia.com/gpumem` / `-percentage` / `gpucores`; default memory is the whole card | HAMi scheduler extender | Yes, CUDA interception (`libvgpu.so`) | Device plugin node annotation (`devmem`) | `CUDA_ERROR_OUT_OF_MEMORY` | CUDA only |
| HAMi-core Vulkan layer (unreleased, 2026-12) | Same budget | In-container shared region | Yes, Vulkan implicit layer | Same | `VK_ERROR_OUT_OF_DEVICE_MEMORY` | Yes, Vulkan |
| HAMi `operatingmode: cgroup` | Same resources | HAMi scheduler | Yes, driver cgroup limit via CDI hook (r620+) | Same | Allocation fails | As NVML per-cgroup row |
| Volcano old sharing (deprecated) | `volcano.sh/gpu-memory` | Volcano `deviceshare` | No ("Without memory isolation") | Device plugin | Nothing stops it | Not addressed |
| Volcano vGPU | `volcano.sh/vgpu-memory` / `-cores` / `-number` | Volcano `deviceshare` | Yes, HAMi-core (CUDA) or MIG | Device plugin | CUDA OOM / MIG slice | As HAMi |
| Nomad | `device "nvidia/gpu" { count }` plus attribute constraints | Nomad scheduler (instances) | Exclusive whole instances | NVML fingerprint | n/a | n/a (whole device) |
| MIG | A profile, e.g. `1g.24gb+gfx` | Driver / hardware | Yes, hardware | Profile | OOM inside the instance | Only `+gfx` on RTX PRO Blackwell and Thor; never GeForce |

## Fit with drydock

What fits drydock's shape:

- **Accounting first is the mainstream starting point.** The NVIDIA DRA driver's `memory` mode is the same design: an optional amount, the sum checked against the card, an omitted amount taking the whole card, and a statement that it is accounting only. HAMi's `defaultMemory: 0` and KEP-5075's no-policy default agree that omitted means the whole card. Alibaba's extender and KAI's default mode are advisory too.
- **Tell the holder its share.** Alibaba passes `ALIYUN_COM_GPU_MEM_DEV` and `ALIYUN_COM_GPU_MEM_CONTAINER` so that a well-behaved application can limit itself. drydock could pass the holder's ask, and the card total, into the container the same way. Vulkan applications can then size themselves to that number.
- **Record what was granted, per share.** KEP-5075's allocation result keeps `consumedCapacity` (rounded) and a `shareID` per share. That matches a holder record in drydockd.
- **Learn the total from NVML, not a config number.** Every system reads it from NVML or a label derived from it.
- **The path to enforcement is now a driver path, not a shim.** The toolkit's CDI hook reads two environment variables and limits the container's cgroup. drydock already lends the card through CDI. On a new enough driver and toolkit, setting `NVIDIA_GPU_MEMORY_LIMIT` on a holder's container could turn the same number into a hard limit later, with no new code in the guest.
- **Observation per holder.** `nvmlDeviceGetMemoryLimits_v1` and `dmem.current`/`dmem.peak` give a per-cgroup figure with no per-process mapping. NVML accounting (`maxMemoryUsage`) and `/proc/$PID/cgroup` are the fallback where those are absent.

What is unclear or needs care:

- **Which total to count against.** `nvmlDeviceGetMemoryInfo` reports `total`. `_v2` also reports `reserved`, and counts it as used [M1]. The DRA driver counts against `total` [N3]. A plan that fills the whole `total` may still fail at run time, because the driver, and any display, hold part of it. Whether drydock should count against `total`, or `total` minus `reserved`, is a choice to make deliberately.
- **Whether Vulkan allocations are charged by the per-cgroup driver limits.** The docs say "all device memory" but show only CUDA. The kernel-module source charges at video-memory allocation [O2]. This needs a test on a card with a Vulkan workload. That test belongs on a non-fleet host, not feta, and was not run here.
- **Feta's driver, toolkit and kernel.** Feta needs driver r615+ (HAMi says r620), toolkit 1.20.1+, cgroup v2, and kernel 6.14+ for `dmem`. Without `dmem` the `misc` fallback is used. None of this was checked, because lab machines were out of scope.
- **Docker leaf cgroups.** NVIDIA says a limit set on the Docker root or slice may not reach the container, so it must be set on the container's own leaf. The toolkit hook does that itself from the container PID [T1][M3].
- **Whether Vulkan processes appear in NVML's graphics list.** NVML names OpenGL and DirectX only.
- **NVML PIDs and namespaces.** NVML's docs do not state which PID namespace its PIDs belong to.
- **HAMi-core's Vulkan layer.** It is weeks old, untagged and unreleased. It needs the layer manifest and library inside the guest, and `HAMI_VULKAN_ENABLE=1`.
- **Compute is never part of memory accounting.** Every memory-based system leaves SMs shared, and the DRA driver pins them to zero per claim [N1]. A holder that asks for little memory can still take all the GPU's time. Only MPS and HAMi-core limit compute, and only for CUDA.
