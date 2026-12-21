#!/usr/bin/env python3
"""Assemble the optional CEF spike bundle from built parts.

//luchs:LuchsCEF.app runs this with Buck's outputs: the pinned CEF SDK
(luchs/targets.bzl), its libcef_dll_wrapper and luchs built with the `cef`
feature. It compiles the subprocess helper, lays out and ad-hoc signs the
development bundle. Ordinary builds neither download nor link CEF.
"""

import argparse
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cef-root', type=Path, required=True, help='the unpacked CEF binary distribution')
    parser.add_argument('--wrapper-lib', type=Path, required=True, help='the directory holding libcef_dll_wrapper.a')
    parser.add_argument('--luchs', type=Path, required=True, help='luchs built with the cef feature')
    parser.add_argument('--helper-source', type=Path, required=True, help='native/cef/helper.mm')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if platform.system() != 'Darwin' or platform.machine() != 'arm64':
        parser.error('The spike currently validates macOS arm64 only')
    bundle = args.output.resolve()
    if bundle.exists():
        raise RuntimeError(f'Refusing to overwrite an existing bundle: {bundle}')
    sdk = args.cef_root.resolve()
    if not (sdk / 'include/cef_app.h').is_file():
        raise RuntimeError('Not a CEF binary distribution')
    wrapper = args.wrapper_lib.resolve()
    contents = bundle / 'Contents'
    frameworks, macos = contents / 'Frameworks', contents / 'MacOS'
    macos.mkdir(parents=True)
    frameworks.mkdir()
    shutil.copy2(args.luchs, macos / 'LuchsCEF')
    shutil.copytree(
        sdk / 'Release/Chromium Embedded Framework.framework',
        frameworks / 'Chromium Embedded Framework.framework', symlinks=True,
    )
    info = {
        'CFBundleIdentifier': 'work.flotilla.luchs.cef-spike',
        'CFBundleName': 'LuchsCEF', 'CFBundleExecutable': 'LuchsCEF',
        'CFBundlePackageType': 'APPL', 'CFBundleVersion': '1',
        'LSUIElement': True, 'NSHighResolutionCapable': True,
    }
    (contents / 'Info.plist').write_bytes(plistlib.dumps(info))
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)
        helper = scratch / 'cef-helper'
        subprocess.run([
            'clang++', '-std=c++20', '-fobjc-arc', '-O2', '-DCEF_USE_SANDBOX=1',
            '-I', str(sdk), str(args.helper_source.resolve()),
            str(wrapper / 'libcef_dll_wrapper.a'), '-framework', 'AppKit', '-o', str(helper),
        ], check=True)
        entitlements = scratch / 'entitlements.plist'
        entitlements.write_bytes(plistlib.dumps({
            'com.apple.security.cs.allow-jit': True,
            'com.apple.security.cs.allow-unsigned-executable-memory': True,
            'com.apple.security.cs.disable-library-validation': True,
            'com.apple.security.get-task-allow': True,
        }))
        for suffix in ['', ' (Alerts)', ' (GPU)', ' (Plugin)', ' (Renderer)']:
            name = 'LuchsCEF Helper' + suffix
            helper_bundle = frameworks / (name + '.app')
            directory = helper_bundle / 'Contents/MacOS'
            directory.mkdir(parents=True)
            shutil.copy2(helper, directory / name)
            identifier = suffix.replace(' ', '').replace('(', '-').replace(')', '').lower()
            helper_info = dict(
                info, CFBundleName=name, CFBundleExecutable=name,
                CFBundleIdentifier='work.flotilla.luchs.cef-spike.helper' + identifier,
            )
            (helper_bundle / 'Contents/Info.plist').write_bytes(plistlib.dumps(helper_info))
            subprocess.run([
                'codesign', '--force', '--sign', '-', '--entitlements', str(entitlements), str(helper_bundle),
            ], check=True)
        subprocess.run([
            'codesign', '--force', '--deep', '--sign', '-', '--entitlements', str(entitlements), str(bundle),
        ], check=True)
    print(bundle / 'Contents/MacOS/LuchsCEF', flush=True)


if __name__ == '__main__':
    main()
