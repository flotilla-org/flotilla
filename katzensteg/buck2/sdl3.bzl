"""SDL 3 built from its pinned source as a cxx_library (Linux).

Replaces katzensteg-ci.yml's "Build SDL3" step, which cloned SDL's
release-3.2.30 tag and built it with CMake. CMake compiles the sources its
CMakeLists.txt globs (`sdl_glob_sources`) plus the drivers the configuration
enables; Buck cannot glob inside an archive, so they are listed here, for the
configuration buck2/sdl3/SDL_build_config.h describes.
"""

SDL3_VERSION = "3.2.30"

# Directory under src/ -> sources, as CMake's globs give them plus the
# configuration's drivers (the dummy ones where a subsystem is disabled).
_SOURCES = {
    "": ["SDL.c", "SDL_assert.c", "SDL_error.c", "SDL_guid.c", "SDL_hashtable.c", "SDL_hints.c", "SDL_list.c", "SDL_log.c", "SDL_properties.c", "SDL_utils.c"],
    "atomic": ["SDL_atomic.c", "SDL_spinlock.c"],
    "audio": ["SDL_audio.c", "SDL_audiocvt.c", "SDL_audiodev.c", "SDL_audioqueue.c", "SDL_audioresample.c", "SDL_audiotypecvt.c", "SDL_mixer.c", "SDL_wave.c"],
    "audio/disk": ["SDL_diskaudio.c"],
    "audio/dummy": ["SDL_dummyaudio.c"],
    "camera": ["SDL_camera.c"],
    "camera/dummy": ["SDL_camera_dummy.c"],
    "core": ["SDL_core_unsupported.c"],
    "core/linux": ["SDL_threadprio.c"],
    "core/unix": ["SDL_appid.c", "SDL_gtk.c", "SDL_poll.c"],
    "cpuinfo": ["SDL_cpuinfo.c"],
    "dialog": ["SDL_dialog.c", "SDL_dialog_utils.c"],
    "dialog/dummy": ["SDL_dummydialog.c"],
    "dynapi": ["SDL_dynapi.c"],
    "events": ["SDL_categories.c", "SDL_clipboardevents.c", "SDL_displayevents.c", "SDL_dropevents.c", "SDL_events.c", "SDL_eventwatch.c", "SDL_keyboard.c", "SDL_keymap.c", "SDL_keysym_to_keycode.c", "SDL_keysym_to_scancode.c", "SDL_mouse.c", "SDL_pen.c", "SDL_quit.c", "SDL_scancode_tables.c", "SDL_touch.c", "SDL_windowevents.c", "imKStoUCS.c"],
    "filesystem": ["SDL_filesystem.c"],
    "filesystem/posix": ["SDL_sysfsops.c"],
    "filesystem/unix": ["SDL_sysfilesystem.c"],
    "gpu": ["SDL_gpu.c"],
    "haptic": ["SDL_haptic.c"],
    "haptic/dummy": ["SDL_syshaptic.c"],
    "hidapi": ["SDL_hidapi.c"],
    "io": ["SDL_asyncio.c", "SDL_iostream.c"],
    "io/generic": ["SDL_asyncio_generic.c"],
    "joystick": ["SDL_gamepad.c", "SDL_joystick.c", "SDL_steam_virtual_gamepad.c", "controller_type.c"],
    "joystick/dummy": ["SDL_sysjoystick.c"],
    "loadso/dlopen": ["SDL_sysloadso.c"],
    "locale": ["SDL_locale.c"],
    "locale/unix": ["SDL_syslocale.c"],
    "main": ["SDL_main_callbacks.c", "SDL_runapp.c"],
    "main/generic": ["SDL_sysmain_callbacks.c"],
    "misc": ["SDL_url.c"],
    "misc/unix": ["SDL_sysurl.c"],
    "power": ["SDL_power.c"],
    "process": ["SDL_process.c"],
    "process/posix": ["SDL_posixprocess.c"],
    "render": ["SDL_render.c", "SDL_render_unsupported.c", "SDL_yuv_sw.c"],
    "render/software": ["SDL_blendfillrect.c", "SDL_blendline.c", "SDL_blendpoint.c", "SDL_drawline.c", "SDL_drawpoint.c", "SDL_render_sw.c", "SDL_rotate.c", "SDL_triangle.c"],
    "sensor": ["SDL_sensor.c"],
    "sensor/dummy": ["SDL_dummysensor.c"],
    "stdlib": ["SDL_crc16.c", "SDL_crc32.c", "SDL_getenv.c", "SDL_iconv.c", "SDL_malloc.c", "SDL_memcpy.c", "SDL_memmove.c", "SDL_memset.c", "SDL_mslibc.c", "SDL_murmur3.c", "SDL_qsort.c", "SDL_random.c", "SDL_stdlib.c", "SDL_string.c", "SDL_strtokr.c"],
    "storage": ["SDL_storage.c"],
    "storage/generic": ["SDL_genericstorage.c"],
    "thread": ["SDL_thread.c"],
    "thread/pthread": ["SDL_syscond.c", "SDL_sysmutex.c", "SDL_sysrwlock.c", "SDL_syssem.c", "SDL_systhread.c", "SDL_systls.c"],
    "time": ["SDL_time.c"],
    "time/unix": ["SDL_systime.c"],
    "timer": ["SDL_timer.c"],
    "timer/unix": ["SDL_systimer.c"],
    "tray": ["SDL_tray_utils.c"],
    "tray/dummy": ["SDL_tray.c"],
    "video": ["SDL_RLEaccel.c", "SDL_blit.c", "SDL_blit_0.c", "SDL_blit_1.c", "SDL_blit_A.c", "SDL_blit_N.c", "SDL_blit_auto.c", "SDL_blit_copy.c", "SDL_blit_slow.c", "SDL_bmp.c", "SDL_clipboard.c", "SDL_egl.c", "SDL_fillrect.c", "SDL_pixels.c", "SDL_rect.c", "SDL_stb.c", "SDL_stretch.c", "SDL_surface.c", "SDL_video.c", "SDL_video_unsupported.c", "SDL_vulkan_utils.c", "SDL_yuv.c"],
    "video/dummy": ["SDL_nullevents.c", "SDL_nullframebuffer.c", "SDL_nullvideo.c"],
    "video/yuv2rgb": ["yuv_rgb_lsx.c", "yuv_rgb_sse.c", "yuv_rgb_std.c"],
}

SDL3_SOURCES = ["src/" + (d + "/" if d else "") + f for d, files in _SOURCES.items() for f in files]

def sdl3(name, visibility = None):
    """`name`: libSDL3.so.0 with SDL's headers; `name`-src: the source."""
    native.http_archive(
        name = name + "-src",
        urls = ["https://github.com/libsdl-org/SDL/archive/refs/tags/release-{}.tar.gz".format(SDL3_VERSION)],
        sha256 = "8bfb8f70a72f216dff66cde64b9d7b863d5e8aa46be7f2fd400d7f1f9baafe76",
        strip_prefix = "SDL-release-" + SDL3_VERSION,
        type = "tar.gz",
        sub_targets = ["include", "src", "src/dynapi/SDL_dynapi.sym"] + SDL3_SOURCES,
    )
    native.cxx_library(
        name = name,
        srcs = [":{}-src[{}]".format(name, f) for f in SDL3_SOURCES],
        headers = {"SDL_build_config.h": "buck2/sdl3/SDL_build_config.h"},
        header_namespace = "",
        # CMake's flags for a Release build: hidden visibility (SDL_DECLSPEC
        # exports the API), and USING_GENERATED_CONFIG_H, with which SDL's
        # own include/build_config/SDL_build_config.h refuses to be used.
        preprocessor_flags = [
            "-DUSING_GENERATED_CONFIG_H",
            "-D_REENTRANT",
            "-I$(location :{}-src[include])".format(name),
            "-I$(location :{}-src[src])".format(name),
        ],
        compiler_flags = ["-O2", "-fvisibility=hidden", "-Wno-deprecated-declarations"],
        exported_preprocessor_flags = ["-I$(location :{}-src[include])".format(name)],
        # SDL's symbol versions, as CMake links them.
        linker_flags = ["-Wl,--version-script=$(location :{}-src[src/dynapi/SDL_dynapi.sym])".format(name), "-lm", "-ldl", "-lpthread"],
        soname = "libSDL3.so.0",
        preferred_linkage = "shared",
        target_compatible_with = ["prelude//os:linux"],
        visibility = visibility,
    )
