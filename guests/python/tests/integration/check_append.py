"""Check RWF_APPEND on the temporary filesystem used for WASI tests."""
import ctypes
import errno
import os
import platform
import tempfile


class Iovec(ctypes.Structure):
    _fields_ = [('base', ctypes.c_void_p), ('length', ctypes.c_size_t)]


# Probe libc directly: managed Python may lack os.pwritev flag support.
libc = ctypes.CDLL(None, use_errno=True)
libc.pwritev2.argtypes = [
    ctypes.c_int, ctypes.POINTER(Iovec), ctypes.c_int,
    ctypes.c_longlong, ctypes.c_int,
]
libc.pwritev2.restype = ctypes.c_ssize_t
payload = ctypes.create_string_buffer(b'next\n')
vector = Iovec(ctypes.cast(payload, ctypes.c_void_p), 5)
print(f'Kernel: {platform.release()}; temp dir: {tempfile.gettempdir()}')
with tempfile.TemporaryFile() as file:
    file.write(b'first-long-record\n')
    file.flush()
    written = libc.pwritev2(file.fileno(), ctypes.byref(vector), 1, 0, 0x10)
    if written == -1:
        code = ctypes.get_errno()
        if code not in (errno.ENOSYS, errno.EOPNOTSUPP):
            raise OSError(code, os.strerror(code))
        print('RWF_APPEND unavailable; WASI uses the O_APPEND fallback')
    else:
        assert written == 5, 'Temporary filesystem performed a short append'
        file.seek(0)
        assert file.read() == b'first-long-record\nnext\n', \
            'Temporary filesystem overwrites files instead of appending'
