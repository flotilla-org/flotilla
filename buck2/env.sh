#!/bin/bash
# Realize the pinned toolchain (nix/toolchain.nix) and name it in
# .buckconfig.local, where toolchains/BUCK reads it (#4863). A macOS worker
# also names its pinned Xcode; a Windows host its Vulkan SDK tools:
#   [xcode] developer_dir = /Applications/Xcode_26.2.app/Contents/Developer
#   [tools] slangc = C:/VulkanSDK/1.4.363.1/Bin/slangc.exe
#           spirv_cross = C:/VulkanSDK/1.4.363.1/Bin/spirv-cross.exe
set -eu
cd "$(dirname "$0")/.."
toolchain=$(nix-build --no-out-link nix/toolchain.nix)
printf '[nix]\ntoolchain = %s\n' "$toolchain" > .buckconfig.local
echo "$toolchain"
