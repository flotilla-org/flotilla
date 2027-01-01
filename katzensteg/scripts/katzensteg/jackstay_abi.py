"""ctypes mirrors of the Jackstay C ABI's track handshake types, shared by the
Katzensteg consumers (test_jackstay*.py). They follow include/jackstay_handshake.h
and include/capture_transfer.h; the sizes below are the ones the C header's
smoke test pins, checked at import so a stale mirror fails before any call
can write past it.
"""
import ctypes as C

ABI_VERSION = (0 << 16) | 22

VIDEO_FORM_NONE, VIDEO_FORM_CPU, VIDEO_FORM_D3D11, VIDEO_FORM_IOSURFACE, VIDEO_FORM_DMABUF = range(5)
VIDEO_MAX_FORMS = 8


class AudioFormat(C.Structure):
    _fields_ = [("rate", C.c_uint32), ("channels", C.c_uint16), ("layout", C.c_uint8), ("sample", C.c_uint8)]


class AudioDescriptor(C.Structure):
    _fields_ = [("format", AudioFormat), ("block_frames", C.c_uint32), ("blocks", C.c_uint32)]


class VideoForm(C.Structure):
    _fields_ = [("form", C.c_uint32), ("formats", C.c_uint32), ("adapter", C.c_uint8 * 8), ("render_node", C.c_uint64)]


class VideoDescriptor(C.Structure):
    _fields_ = [("form_count", C.c_uint32), ("reserved", C.c_uint32), ("forms", VideoForm * VIDEO_MAX_FORMS)]


class TrackOffer(C.Structure):
    _fields_ = [
        ("id", C.c_uint64),
        ("kind", C.c_char_p),
        ("label", C.c_char_p),
        ("descriptor", C.c_void_p),
        ("descriptor_len", C.c_size_t),
        ("direction", C.c_uint32),
        ("reserved", C.c_uint32),
        ("audio", AudioDescriptor),
        ("video", VideoDescriptor),
    ]


class TrackSelection(C.Structure):
    _fields_ = [("id", C.c_uint64), ("required", C.c_uint32), ("write", C.c_uint32), ("form", C.c_uint32), ("reserved", C.c_uint32)]


class TrackAdmission(C.Structure):
    _fields_ = [("id", C.c_uint64), ("result", C.c_uint32), ("form", C.c_uint32)]


class TrackNotice(C.Structure):
    _fields_ = [("type", C.c_uint32), ("reserved", C.c_uint32), ("track", TrackOffer)]


_POINTER = C.sizeof(C.c_void_p)
assert C.sizeof(VideoDescriptor) == 8 + VIDEO_MAX_FORMS * 24
assert C.sizeof(TrackOffer) == 32 + 3 * _POINTER + C.sizeof(C.c_size_t) + C.sizeof(VideoDescriptor)
assert (C.sizeof(TrackSelection), C.sizeof(TrackAdmission)) == (24, 16)
assert C.sizeof(TrackNotice) == 8 + C.sizeof(TrackOffer)
